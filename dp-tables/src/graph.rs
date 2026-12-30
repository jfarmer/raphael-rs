//! Nodes, and the moves between them, in the solver's own types.
use crate::{
    AtomicFlag, BuildError, Refusal,
    memory::{map_bytes, vec_bytes},
    stages::split,
};
use rustc_hash::FxHashMap;
use std::{
    hash::Hash,
    iter::once,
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
pub struct Walk {
    edges: Vec<EdgeId>,
    /// See `NodeMap::graph`.
    graph: u32,
}

impl Walk {
    pub(crate) fn new<N>(edges: Vec<EdgeId>, node_map: &NodeMap<N>) -> Self {
        let graph = node_map.graph;
        Self { edges, graph }
    }

    /// `graph` must be the one that the walk is from. A debug build checks this.
    pub fn edges<'a, N: Node, E>(&self, graph: &'a Graph<N, E>) -> impl Iterator<Item = &'a E> {
        let is_same = self.graph == graph.parts.node_map.graph;
        debug_assert!(is_same, "the walk is from another graph");
        self.edges.iter().map(|&id| graph.edge(id))
    }
}

/// Every node that the root can reach. `E` is whatever the solver wants to know about a move. The
/// stages after this one read it with closures, so one graph can serve several tables.
///
/// The stages keep the graph. A clone shares its memory.
pub struct Graph<N, E> {
    pub(crate) parts: Arc<Parts<N, E>>,
}

pub(crate) struct Parts<N, E> {
    /// The root is the first one.
    pub nodes: Vec<N>,
    pub node_map: Arc<NodeMap<N>>,
    pub edges: Vec<E>,
    /// The moves of each node.
    pub moves: Vec<Vec<Outcomes<(NodeId, EdgeId)>>>,
}

impl<N, E> Clone for Graph<N, E> {
    fn clone(&self) -> Self {
        Self {
            parts: Arc::clone(&self.parts),
        }
    }
}

impl<N: Node, E> Graph<N, E> {
    /// The moves of a node keep the order in which `expand` adds them. `Growing::best_walk` takes the first
    /// best move, so this order decides ties.
    ///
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
        nodes.shrink_to_fit();
        edges.shrink_to_fit();
        moves.shrink_to_fit();
        let graph = unique_number();
        let parts = Parts {
            nodes,
            node_map: Arc::new(NodeMap { ids, graph }),
            edges,
            moves,
        };
        Ok(Self {
            parts: Arc::new(parts),
        })
    }

    /// A graph that the solver has explored itself, for example with several threads. The first node is
    /// the root. A move leads to the node with its number. The moves of a node must all be different.
    pub fn from_moves(nodes: Vec<N>, all: Vec<Vec<Outcomes<(u32, E)>>>) -> Self {
        assert_eq!(nodes.len(), all.len());
        let outcomes = all.iter().flatten().flat_map(Outcomes::as_slice);
        let mut edges = Vec::with_capacity(outcomes.count());
        let mut add = |(to, edge)| {
            assert!((to as usize) < nodes.len(), "a move leads to no node");
            edges.push(edge);
            (NodeId(to), EdgeId(edges.len() as u32 - 1))
        };
        let moves = all.into_iter().map(|moves| {
            let moves = moves.into_iter().map(|outcomes| outcomes.map(&mut add));
            moves.collect()
        });
        let moves = moves.collect();
        let node_map = NodeMap {
            ids: nodes.iter().copied().zip((0..).map(NodeId)).collect(),
            graph: unique_number(),
        };
        let parts = Parts {
            nodes,
            node_map: Arc::new(node_map),
            edges,
            moves,
        };
        Self {
            parts: Arc::new(parts),
        }
    }

    /// Lever, speed and memory only. Nodes with equal edges to equal nodes become one node. The graph
    /// still finds all of them, and `Graph::nodes` has the first one.
    ///
    /// `E` must have everything that the closures of the later stages read, also what `Graph::costs`
    /// reads from the nodes.
    #[must_use]
    pub fn merge_equal(&self) -> Self
    where
        N: Send + Sync,
        E: Clone + Eq + Hash + Send + Sync,
    {
        let Parts {
            nodes,
            node_map,
            edges: _,
            moves,
        } = &*self.parts;
        let targets = |node: usize| moves[node].iter().flat_map(Outcomes::as_slice);
        // Split the nodes by everything except the nodes that their moves lead to.
        let edges = |node: usize| {
            let outcomes = moves[node].iter();
            outcomes.map(|outcomes| outcomes.map(|(_, edge)| self.edge(edge)))
        };
        let (mut classes, mut count) = split(nodes.len(), edges, |_, _| true);
        loop {
            let key = |node| {
                let children = targets(node).map(|&(NodeId(to), _)| classes[to as usize]);
                once(classes[node]).chain(children)
            };
            let (next, next_count) = split(nodes.len(), key, |_, _| true);
            let is_stable = next_count == count;
            (classes, count) = (next, next_count);
            if is_stable {
                break;
            }
        }
        // The number of a class is the number of classes before its first node.
        let mut firsts: Vec<usize> = Vec::with_capacity(count as usize);
        for (node, &class) in classes.iter().enumerate() {
            if class as usize == firsts.len() {
                firsts.push(node);
            }
        }
        let mut edges = Vec::new();
        let mut found = Moves(Vec::new());
        let moves = firsts.iter().map(|&node| {
            for &outcomes in &moves[node] {
                found.push(outcomes.map(|(NodeId(to), edge)| {
                    (NodeId(classes[to as usize]), self.edge(edge).clone())
                }));
            }
            let mut add = |(to, edge)| {
                edges.push(edge);
                (to, EdgeId(edges.len() as u32 - 1))
            };
            let found = found.0.drain(..);
            found.map(|outcomes| outcomes.map(&mut add)).collect()
        });
        let moves = moves.collect();
        let ids = node_map.ids.iter();
        let ids = ids.map(|(&node, &NodeId(id))| (node, NodeId(classes[id as usize])));
        let node_map = NodeMap {
            ids: ids.collect(),
            graph: unique_number(),
        };
        let parts = Parts {
            nodes: firsts.iter().map(|&node| nodes[node]).collect(),
            node_map: Arc::new(node_map),
            edges,
            moves,
        };
        Self {
            parts: Arc::new(parts),
        }
    }

    /// See `NodeMap::find`.
    pub fn find(&self, node: &N) -> Option<KnownNode> {
        self.parts.node_map.find(node)
    }

    pub fn node_map(&self) -> &NodeMap<N> {
        &self.parts.node_map
    }

    pub(crate) fn edge(&self, EdgeId(id): EdgeId) -> &E {
        &self.parts.edges[id as usize]
    }

    /// Every node with its moves, for a solver that computes something of its own from the graph.
    pub fn nodes(&self) -> impl Iterator<Item = (&N, impl Iterator<Item = Outcomes<(&N, &E)>>)> {
        self.nodes_as(&self.parts.nodes)
    }

    /// The same as `nodes`, but with a value in place of each node. `values` has them in the order of
    /// `nodes`.
    ///
    /// # Panics
    ///
    /// Panics if there is not one value for each node.
    pub fn nodes_as<'a, T>(
        &'a self,
        values: &'a [T],
    ) -> impl Iterator<Item = (&'a T, impl Iterator<Item = Outcomes<(&'a T, &'a E)>>)> {
        assert_eq!(values.len(), self.parts.nodes.len());
        values.iter().zip(&self.parts.moves).map(|(value, moves)| {
            let moves = moves.iter().map(|outcomes| {
                outcomes.map(|(NodeId(to), edge)| (&values[to as usize], self.edge(edge)))
            });
            (value, moves)
        })
    }

    pub fn node_count(&self) -> usize {
        self.parts.nodes.len()
    }

    /// The memory of the graph, without the `NodeMap` and without what the nodes and the edges
    /// allocate.
    pub fn bytes(&self) -> usize {
        let Parts {
            nodes,
            node_map: _,
            edges,
            moves,
        } = &*self.parts;
        let each = moves.iter().map(vec_bytes).sum::<usize>();
        vec_bytes(nodes) + vec_bytes(edges) + vec_bytes(moves) + each
    }
}
