//! Nodes, and the moves between them, in the solver's own types.
use crate::{
    AtomicFlag, BuildError, Refusal,
    memory::{Buffer, Counted, CountedMap, MemoryBudget, OutOfMemory},
    stages::{Classes, split, split_by_children},
};
use rayon::{iter::repeat_n, prelude::*};
use std::{
    hash::Hash,
    mem,
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
};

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
    ids: CountedMap<N, NodeId>,
    /// A different number for every graph.
    graph: u32,
}

impl<N: Node> NodeMap<N> {
    /// `nodes` must have the number of its nodes.
    fn collect(
        memory: &MemoryBudget,
        nodes: impl ExactSizeIterator<Item = (N, NodeId)>,
    ) -> Result<Self, OutOfMemory> {
        let mut ids = memory.map(nodes.len())?;
        for (node, id) in nodes {
            ids.insert(node, id)?;
        }
        Ok(Self {
            ids,
            graph: unique_number(),
        })
    }

    /// `None` if the graph does not have the node. This hashes the node.
    pub fn find(&self, node: &N) -> Option<KnownNode> {
        let id = *self.ids.get(node)?;
        let graph = self.graph;
        Some(KnownNode { id, graph })
    }

    /// At least the memory of the map, without what the nodes allocate.
    pub fn bytes(&self) -> usize {
        self.ids.bytes()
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
    pub nodes: Buffer<N>,
    pub node_map: Arc<NodeMap<N>>,
    pub edges: Buffer<E>,
    pub moves: NodeMoves,
    /// The graph and everything that is made from it use this memory.
    pub memory: MemoryBudget,
}

/// The moves of each node, one node after the other.
pub(crate) struct NodeMoves {
    /// The edges have the numbers from 0 in this order.
    all: Buffer<Outcomes<(NodeId, EdgeId)>>,
    /// Where the moves of each node end in `all`. The first entry is for the moves before the root.
    ends: Buffer<usize>,
}

impl NodeMoves {
    /// The number of nodes.
    pub fn len(&self) -> usize {
        self.ends.len() - 1
    }

    pub fn of(&self, NodeId(node): NodeId) -> &[Outcomes<(NodeId, EdgeId)>] {
        let node = node as usize;
        &self.all[self.ends[node]..self.ends[node + 1]]
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &[Outcomes<(NodeId, EdgeId)>]> {
        self.ends.windows(2).map(|ends| &self.all[ends[0]..ends[1]])
    }

    /// The number of edges that the first `nodes` nodes have.
    pub fn edges_before(&self, nodes: usize) -> usize {
        let last = self.all[..self.ends[nodes]].last();
        let last = last.and_then(|outcomes| outcomes.as_slice().last());
        last.map_or(0, |&(_, EdgeId(edge))| edge as usize + 1)
    }

    /// The nodes in groups for parallel work.
    pub fn groups(&self) -> impl Iterator<Item = Range<usize>> + Clone + use<> {
        let nodes = self.len();
        let starts = (0..nodes).step_by(NODES_PER_TASK);
        starts.map(move |start| start..nodes.min(start + NODES_PER_TASK))
    }

    fn bytes(&self) -> usize {
        self.all.bytes() + self.ends.bytes()
    }
}

/// A task for the moves of nodes or rows works on this many of them. Starting a task for every node
/// would take longer than most of the work, and a small graph still has enough tasks for all threads.
pub(crate) const NODES_PER_TASK: usize = 1 << 8;

/// Split `items` into slices that end at `ends`.
pub(crate) fn split_at_ends<T>(
    mut items: &mut [T],
    ends: impl Iterator<Item = usize>,
) -> impl Iterator<Item = &mut [T]> {
    let mut start = 0;
    ends.map(move |end| {
        let (slice, rest) = mem::take(&mut items).split_at_mut(end - start);
        (items, start) = (rest, end);
        slice
    })
}

// Later stages store the counts as u32 too, so the largest ID is u32::MAX - 1.
fn next_id(len: usize) -> Result<u32, Refusal> {
    match u32::try_from(len) {
        Ok(id) if id < u32::MAX => Ok(id),
        _ => Err(Refusal::TooLarge),
    }
}

/// The most nodes in a `Batch`.
const BATCH: usize = 1 << 12;

/// `Batch::expand` collects the moves of this many nodes in the same lists, so that the lists need few
/// allocations.
const EXPAND_CHUNK: usize = 1 << 5;

/// Where a move leads before all nodes of a batch have numbers.
#[derive(Clone, Copy)]
enum Target {
    Known(NodeId),
    /// An index in `Found::new_nodes`.
    New(u32),
}

/// The moves of some nodes of a batch. Threads can collect them at the same time, because they only
/// read the graph.
struct Found<N, E, T> {
    /// The nodes that the graph did not have before the batch, in the order of the moves. A node can
    /// occur more than once.
    new_nodes: Buffer<N>,
    /// The edges of all moves, in the order of the moves.
    edges: Buffer<E>,
    moves: Buffer<Outcomes<Target>>,
    /// Where the moves of each node end in `moves`.
    ends: Buffer<usize>,
    items: Buffer<T>,
}

impl<N: Node, E: Counted, T: Counted> Found<N, E, T> {
    fn new(memory: &MemoryBudget, nodes: usize, capacity: usize) -> Result<Self, OutOfMemory> {
        Ok(Self {
            new_nodes: memory.buffer(capacity)?,
            edges: memory.buffer(capacity)?,
            moves: memory.buffer(capacity)?,
            ends: memory.buffer(nodes)?,
            items: memory.buffer(capacity)?,
        })
    }

    /// Add the moves of the next node.
    fn push_row(
        &mut self,
        node_map: &NodeMap<N>,
        row: impl IntoIterator<Item = Outcomes<(N, E)>>,
    ) -> Result<(), Refusal> {
        // Consecutive outcomes often lead to the same node. Skip the second lookup.
        let mut last = None;
        for outcomes in row {
            let mut target = |found: &mut Self, (to, edge)| {
                let target = match last {
                    Some((node, target)) if node == to => target,
                    _ => found.find(node_map, to)?,
                };
                last = Some((to, target));
                found.edges.push_or_grow(edge)?;
                Ok::<_, Refusal>(target)
            };
            let targets = match outcomes {
                Outcomes::Single(a) => Outcomes::Single(target(self, a)?),
                Outcomes::Worst([a, b]) => Outcomes::Worst([target(self, a)?, target(self, b)?]),
            };
            self.moves.push_or_grow(targets)?;
        }
        self.ends.push(self.moves.len());
        Ok(())
    }

    fn find(&mut self, node_map: &NodeMap<N>, node: N) -> Result<Target, Refusal> {
        if let Some(&id) = node_map.ids.get(&node) {
            return Ok(Target::Known(id));
        }
        let index = next_id(self.new_nodes.len())?;
        self.new_nodes.push_or_grow(node)?;
        Ok(Target::New(index))
    }
}

/// A graph that the solver explores in batches, for example to prepare something for the next nodes or
/// to use several threads. [`Graph::explore`] is simpler if it needs neither.
///
/// ```
/// # use dp_tables::{AtomicFlag, GraphBuilder, Outcomes::Single, memory::MemoryBudget};
/// # let (memory, stop) = (MemoryBudget::unlimited(), AtomicFlag::new());
/// let mut graph = GraphBuilder::new(1_u32, 100, &memory, &stop)?;
/// while let Some(batch) = graph.next_batch() {
///     batch.expand(|node| (2 * node..2 * node + 2).filter(|&to| to <= 20).map(|to| Single((to, ()))))?;
/// }
/// assert_eq!(graph.finish()?.node_count(), 20);
/// # Ok::<_, dp_tables::BuildError>(())
/// ```
pub struct GraphBuilder<'s, N, E, T = ()> {
    memory: MemoryBudget,
    stop: &'s AtomicFlag,
    /// In the order in which they were found. The first `expanded` ones have their moves in `tasks`.
    nodes: Buffer<N>,
    node_map: NodeMap<N>,
    tasks: Buffer<Numbered<N, E, T>>,
    expanded: usize,
    edge_count: usize,
    /// The most edges or items of a task so far. The lists of new tasks start with this capacity, so that
    /// they seldom grow.
    largest_task: usize,
    limit: usize,
    /// Set while a batch expands. It stays set if the batch returns an error.
    poisoned: bool,
}

struct Numbered<N, E, T> {
    found: Found<N, E, T>,
    new_ids: Buffer<NodeId>,
}

impl<N: Node, E: Counted, T: Counted> Counted for Numbered<N, E, T> {}

/// The next nodes that a solver expands.
///
/// It borrows the graph and `expand` consumes it, so the moves of a node cannot be added twice or to
/// another node. If it is dropped, the next batch has the same nodes.
#[must_use]
pub struct Batch<'a, 's, N, E, T = ()> {
    graph: &'a mut GraphBuilder<'s, N, E, T>,
}

impl<N: Node, E: Counted + Send> Batch<'_, '_, N, E> {
    /// Add the moves that `expand` returns for each node. This calls `expand` and reads its moves in
    /// parallel. The moves of a node must all be different.
    ///
    /// # Errors
    ///
    /// The same as [`Self::expand_with_items`].
    pub fn expand<R>(self, expand: impl Fn(N) -> R + Sync) -> Result<(), BuildError>
    where
        R: IntoIterator<Item = Outcomes<(N, E)>>,
    {
        self.expand_with_items(|node, _| Ok(expand(node)))
    }
}

impl<N: Node, E: Counted + Send, T: Counted + Send> Batch<'_, '_, N, E, T> {
    /// In the order in which the graph found them.
    pub fn nodes(&self) -> &[N] {
        let nodes = self.graph.pending();
        &nodes[..nodes.len().min(BATCH)]
    }

    /// The same as [`Self::expand`] for edges that refer to items. `expand` adds the items of a node to a
    /// list that it shares with other nodes. [`GraphBuilder::finish_with_items`] joins the lists.
    ///
    /// # Errors
    ///
    /// Returns [`BuildError::Interrupted`] if `stop` is set before or after the calls of `expand`. This
    /// takes priority over other errors.
    /// Returns the errors of `expand`. The graph is refused with [`Refusal::TooManyNodes`] on discovering
    /// more nodes than the limit, or [`Refusal::TooLarge`] if the node or edge count would exceed
    /// `u32::MAX`. The budget counts the collected moves. Each thread has lists that grow, so the number of
    /// threads can decide whether the last bytes of the budget are enough.
    ///
    /// The graph cannot be used after an error.
    pub fn expand_with_items<R>(
        self,
        expand: impl Fn(N, &mut Buffer<T>) -> Result<R, OutOfMemory> + Sync,
    ) -> Result<(), BuildError>
    where
        R: IntoIterator<Item = Outcomes<(N, E)>>,
    {
        self.graph.poisoned = true;
        check_stop(self.graph.stop)?;
        let tasks = self.nodes().par_chunks(EXPAND_CHUNK);
        let mut results = self.graph.memory.list(tasks.len())?;
        let GraphBuilder {
            memory,
            node_map,
            largest_task,
            ..
        } = &*self.graph;
        results.par_extend(tasks.map(|nodes| {
            let mut found = Found::new(memory, nodes.len(), *largest_task)?;
            for &node in nodes {
                let row = expand(node, &mut found.items)?;
                found.push_row(node_map, row)?;
            }
            Ok::<_, BuildError>(found)
        }));
        check_stop(self.graph.stop)?;
        for found in results.drain(..) {
            let added = found.and_then(|found| Ok(self.graph.add_task(found)?));
            check_stop(self.graph.stop)?;
            added?;
        }
        self.graph.poisoned = false;
        Ok(())
    }
}

impl<'s, N: Node, E: Counted, T: Counted> GraphBuilder<'s, N, E, T> {
    /// A graph with only the root. The graph keeps a clone of `memory`, as in [`Graph::explore`].
    ///
    /// # Errors
    ///
    /// Returns [`BuildError::Interrupted`] if `stop` is set, and refuses a `limit` of 0.
    pub fn new(
        root: N,
        limit: usize,
        memory: &MemoryBudget,
        stop: &'s AtomicFlag,
    ) -> Result<Self, BuildError> {
        check_stop(stop)?;
        if limit == 0 {
            return Err(Refusal::TooManyNodes.into());
        }
        Ok(Self {
            memory: memory.clone(),
            stop,
            nodes: memory.collect([root].into_iter())?,
            node_map: NodeMap::collect(memory, [(root, NodeId(0))].into_iter())?,
            tasks: memory.buffer(0)?,
            expanded: 0,
            edge_count: 0,
            largest_task: 0,
            limit,
            poisoned: false,
        })
    }

    /// The next nodes to expand, or `None` if all nodes have their moves.
    ///
    /// # Panics
    ///
    /// Panics if an earlier batch returned an error.
    pub fn next_batch(&mut self) -> Option<Batch<'_, 's, N, E, T>> {
        self.assert_usable();
        (!self.pending().is_empty()).then_some(Batch { graph: self })
    }

    fn assert_usable(&self) {
        assert!(!self.poisoned, "an earlier batch returned an error");
    }

    fn pending(&self) -> &[N] {
        &self.nodes[self.expanded..]
    }

    /// The order of the calls decides the numbers of the new nodes, so it must be the order of the tasks.
    fn add_task(&mut self, found: Found<N, E, T>) -> Result<(), Refusal> {
        let mut new_ids = self.memory.buffer(found.new_nodes.len())?;
        for &node in &found.new_nodes {
            new_ids.push(self.find_or_add_node(node)?);
        }
        self.edge_count += found.edges.len();
        if let Some(last) = self.edge_count.checked_sub(1) {
            next_id(last)?;
        }
        self.expanded += found.ends.len();
        let size = found.edges.len().max(found.items.len());
        self.largest_task = self.largest_task.max(size);
        Ok(self.tasks.push_or_grow(Numbered { found, new_ids })?)
    }

    fn find_or_add_node(&mut self, node: N) -> Result<NodeId, Refusal> {
        if let Some(&id) = self.node_map.ids.get(&node) {
            return Ok(id);
        }
        if self.nodes.len() >= self.limit {
            return Err(Refusal::TooManyNodes);
        }
        let id = NodeId(next_id(self.nodes.len())?);
        self.nodes.push_or_grow(node)?;
        self.node_map.ids.insert(node, id)?;
        Ok(id)
    }

    /// The same as [`Self::finish`] for edges that refer to items. `number` gets each edge and the number
    /// of items before the list that the edge refers to.
    pub fn finish_with_items(
        mut self,
        number: impl Fn(E, usize) -> E + Sync,
    ) -> Result<(Graph<N, E>, Buffer<T>), OutOfMemory>
    where
        E: Clone + Send + Sync,
        T: Clone + Send + Sync,
    {
        self.assert_usable();
        assert!(self.pending().is_empty(), "a node is not expanded");
        self.nodes.shrink_to_fit();
        let (edges, (moves, items)) = rayon::join(
            || self.join_edges(&number),
            || rayon::join(|| self.join_moves(), || self.join_items()),
        );
        let parts = Parts {
            nodes: self.nodes,
            node_map: Arc::new(self.node_map),
            edges: edges?,
            moves: moves?,
            memory: self.memory,
        };
        let graph = Graph {
            parts: Arc::new(parts),
        };
        Ok((graph, items?))
    }

    fn join_edges(&self, number: impl Fn(E, usize) -> E) -> Result<Buffer<E>, OutOfMemory>
    where
        E: Clone,
    {
        let mut edges = self.memory.buffer(self.edge_count)?;
        let mut first_item = 0;
        for Numbered { found, .. } in &self.tasks {
            let of_task = found.edges.iter().cloned();
            edges.extend(of_task.map(|edge| number(edge, first_item)));
            first_item += found.items.len();
        }
        Ok(edges)
    }

    fn join_moves(&self) -> Result<NodeMoves, OutOfMemory> {
        let count = self.tasks.iter().map(|task| task.found.moves.len()).sum();
        let mut all = self.memory.buffer(count)?;
        let mut ends = self.memory.buffer(self.nodes.len() + 1)?;
        ends.push(0);
        let mut edges = (0..).map(EdgeId);
        for Numbered { found, new_ids } in &self.tasks {
            let first_move = all.len();
            all.extend(found.moves.iter().map(|&outcomes| {
                outcomes.map(|target| {
                    let to = match target {
                        Target::Known(id) => id,
                        Target::New(index) => new_ids[index as usize],
                    };
                    (to, edges.next().expect("every edge has a number"))
                })
            }));
            ends.extend(found.ends.iter().map(|end| first_move + end));
        }
        Ok(NodeMoves { all, ends })
    }

    fn join_items(&self) -> Result<Buffer<T>, OutOfMemory>
    where
        T: Clone,
    {
        let lists = self.tasks.iter().map(|task| &task.found.items);
        let mut items = self
            .memory
            .buffer(lists.clone().map(|list| list.len()).sum())?;
        for list in lists {
            items.extend(list.iter().cloned());
        }
        Ok(items)
    }
}

impl<N: Node, E: Counted + Clone + Send + Sync> GraphBuilder<'_, N, E> {
    /// # Errors
    ///
    /// Returns [`OutOfMemory`] if the budget has no room for a copy of the edges or the moves.
    ///
    /// # Panics
    ///
    /// Panics if a node is not expanded, or if a batch returned an error.
    pub fn finish(self) -> Result<Graph<N, E>, OutOfMemory> {
        let (graph, _) = self.finish_with_items(|edge, _| edge)?;
        Ok(graph)
    }
}

fn check_stop(stop: &AtomicFlag) -> Result<(), BuildError> {
    if stop.is_set() {
        return Err(BuildError::Interrupted);
    }
    Ok(())
}

impl<N, E> Clone for Graph<N, E> {
    fn clone(&self) -> Self {
        Self {
            parts: Arc::clone(&self.parts),
        }
    }
}

impl<N: Node, E> Graph<N, E> {
    /// The graph keeps moves in the order `expand` adds them. For tied scores,
    /// [`best_walk`](crate::Growing::best_walk) prefers a single outcome to a pair,
    /// then takes the first move in graph order.
    ///
    /// If two moves of a node are equal, the graph has only the first one. `E` must have everything that
    /// the closures of the later stages read, because moves with equal edges get equal costs, covers
    /// and scores.
    ///
    /// The graph keeps a clone of `memory`. The later stages and the tables take their memory from it
    /// too.
    ///
    /// # Errors
    ///
    /// Returns [`BuildError::Interrupted`] if `stop` is set before exploration or after any node.
    /// Cancellation takes priority over a limit reached in the same row.
    /// The graph is refused with [`Refusal::TooManyNodes`] on discovering more than `limit` nodes
    /// including the root, or [`Refusal::TooLarge`] if the node or edge count would exceed `u32::MAX`.
    pub fn explore(
        root: N,
        limit: usize,
        memory: &MemoryBudget,
        stop: &AtomicFlag,
        mut expand: impl FnMut(N, &mut Moves<N, E>),
    ) -> Result<Self, BuildError>
    where
        E: Counted + Clone + PartialEq + Send + Sync,
    {
        let mut graph = GraphBuilder::new(root, limit, memory, stop)?;
        let mut row = Moves(Vec::new());
        while !graph.pending().is_empty() {
            let nodes = graph.pending().len().min(EXPAND_CHUNK);
            let mut found = Found::new(memory, nodes, graph.largest_task)?;
            for &node in &graph.pending()[..nodes] {
                expand(node, &mut row);
                check_stop(stop)?;
                found.push_row(&graph.node_map, row.0.drain(..))?;
            }
            graph.add_task(found)?;
        }
        Ok(graph.finish()?)
    }

    /// Lever, speed and memory only. Nodes with equal edges to equal nodes become one node. The graph
    /// still finds all of them, and `Graph::nodes` has the first one.
    ///
    /// `E` must have everything that the rule and the later stages read, because a rule sees only one of
    /// the equal nodes.
    pub fn merge_equal(&self) -> Result<Self, OutOfMemory>
    where
        N: Send + Sync,
        E: Counted + Clone + Eq + Hash + Send + Sync,
    {
        let Parts {
            nodes,
            node_map,
            edges: _,
            moves,
            memory,
        } = &*self.parts;
        let moves_of = |node: usize| moves.of(NodeId(node as u32)).iter();
        // Split the nodes by everything except the nodes that their moves lead to.
        let edges =
            |node: usize| moves_of(node).map(|outcomes| outcomes.map(|(_, edge)| self.edge(edge)));
        let children = |node: usize| {
            let outcomes = moves_of(node).flat_map(Outcomes::as_slice);
            outcomes.map(|&(to, _)| to)
        };
        let classes = split(memory, nodes.len(), |_| false, edges)?;
        let Classes {
            of_nodes: classes,
            firsts,
        } = split_by_children(memory, classes, children)?;
        // Equal moves become one.
        let find_moves = |node: usize, found: &mut Moves<_, _>| {
            for &outcomes in moves_of(node) {
                found.push(
                    outcomes
                        .map(|(NodeId(to), edge)| (NodeId(classes[to as usize]), self.edge(edge))),
                );
            }
        };
        // Where the moves and the edges of each node end. The first entry is for what is before the root.
        let mut ends = memory.buffer::<[usize; 2]>(firsts.len() + 1)?;
        ends.push([0; 2]);
        let none = || Moves(Vec::new());
        let counted = firsts.par_iter().with_min_len(NODES_PER_TASK);
        ends.par_extend(counted.map_init(none, |found, &node| {
            find_moves(node, found);
            let count = found.0.len();
            let outcomes = found.0.drain(..);
            [count, outcomes.map(|moves| moves.as_slice().len()).sum()]
        }));
        let [mut move_count, mut edge_count] = [0; 2];
        for end in ends.iter_mut() {
            move_count += end[0];
            edge_count += end[1];
            *end = [move_count, edge_count];
        }
        let mut edges = memory.buffer(edge_count)?;
        // Every edge gets its own value below.
        if let Some(edge) = self.parts.edges.first() {
            edges.par_extend(repeat_n(edge.clone(), edge_count));
        }
        let mut merged = NodeMoves {
            all: memory.buffer(move_count)?,
            ends: memory.collect(ends.iter().map(|&[moves, _]| moves))?,
        };
        let unset = Outcomes::Single((NodeId(0), EdgeId(0)));
        merged.all.par_extend(repeat_n(unset, move_count));
        let groups = merged.groups();
        let group_ends = groups.clone().map(|nodes| ends[nodes.end]);
        let groups: Vec<_> = groups
            .zip(split_at_ends(
                &mut merged.all,
                group_ends.clone().map(|[moves, _]| moves),
            ))
            .zip(split_at_ends(
                &mut edges,
                group_ends.map(|[_, edges]| edges),
            ))
            .collect();
        groups
            .into_par_iter()
            .for_each_init(none, |found, ((nodes, moves), edges)| {
                let mut moves = moves.iter_mut();
                let mut edges = edges.iter_mut().zip(ends[nodes.start][1] as u32..);
                for &node in &firsts[nodes] {
                    find_moves(node, found);
                    for (outcomes, new) in found.0.drain(..).zip(&mut moves) {
                        *new = outcomes.map(|(to, edge)| {
                            let (new, id) = edges.next().expect("every edge was counted");
                            new.clone_from(edge);
                            (to, EdgeId(id))
                        });
                    }
                }
            });
        let ids = node_map.ids.iter();
        let ids = ids.map(|(&node, &NodeId(id))| (node, NodeId(classes[id as usize])));
        let parts = Parts {
            nodes: memory.collect(firsts.iter().map(|&node| nodes[node]))?,
            node_map: Arc::new(NodeMap::collect(memory, ids)?),
            edges,
            moves: merged,
            memory: memory.clone(),
        };
        Ok(Self {
            parts: Arc::new(parts),
        })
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
        values
            .iter()
            .zip(self.parts.moves.iter())
            .map(|(value, moves)| {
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
            memory: _,
        } = &*self.parts;
        nodes.bytes() + edges.bytes() + moves.bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::{GraphBuilder, MemoryBudget, Outcomes, Refusal};

    #[test]
    fn the_edges_of_a_batch_must_fit() {
        let memory = MemoryBudget::unlimited();
        let stop = crate::AtomicFlag::new();
        for (count, expected) in [(1, Ok(())), (2, Err(Refusal::TooLarge.into()))] {
            let mut graph = GraphBuilder::new(0, 2, &memory, &stop).unwrap();
            graph.edge_count = u32::MAX as usize - 1;
            let batch = graph.next_batch().unwrap();
            let moves = |_| (0..count).map(|to| Outcomes::Single((to, ())));
            assert_eq!(batch.expand(moves), expected);
        }
    }
}
