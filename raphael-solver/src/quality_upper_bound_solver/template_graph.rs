use std::collections::{BTreeMap, BinaryHeap};

use rustc_hash::FxHashMap;

use crate::actions::FULL_SEARCH_ACTIONS;

use super::{
    solver::QualityUbSolverContext,
    state::{ReducedState, Template},
};

/// An action that turns one template into another.
#[derive(Debug, Clone, Copy)]
pub struct Edge {
    pub child: usize,
    pub cp_change: i16,
    pub progress: u16,
    pub quality: u16,
}

#[derive(Debug, Clone)]
pub struct Node {
    pub template: Template,
    /// The highest CP that a reachable state with this template can have.
    pub max_cp: u16,
    pub edges: Vec<Edge>,
}

/// All reachable templates, connected by actions.
#[derive(Debug, Default)]
pub struct TemplateGraph {
    nodes: Vec<Node>,
    ids: FxHashMap<Template, usize>,
    /// Nodes that can be reached with more CP than their `max_cp`, with that CP.
    queue: BinaryHeap<([u8; 4], u16, usize)>,
}

impl TemplateGraph {
    pub const INITIAL_ID: usize = 0;

    /// Starts with only the initial template. The others are added by `resolve_next`.
    pub fn new(initial_state: ReducedState) -> Self {
        let mut graph = Self::default();
        let initial_id = graph.get_id_or_insert(initial_state.template);
        let group_id = initial_state.template.group_id();
        (graph.queue).push((group_id, initial_state.cp, initial_id));
        graph
    }

    /// Resolves the edges of one more node. Returns `false` if the graph is complete.
    pub fn resolve_next(&mut self, context: &QualityUbSolverContext) -> bool {
        while let Some((_, cp, id)) = self.queue.pop() {
            if cp > self.nodes[id].max_cp {
                self.resolve(id, cp, context);
                return true;
            }
        }
        false
    }

    /// Makes sure that `id` has all edges that can be used with `cp`.
    pub fn resolve(&mut self, id: usize, cp: u16, context: &QualityUbSolverContext) {
        if cp <= self.nodes[id].max_cp {
            return;
        }
        let template = self.nodes[id].template;
        let state = ReducedState { cp, template };

        let mut edges = Vec::new();
        let mut children = vec![context.use_virtual_ticker(state)];
        for action in FULL_SEARCH_ACTIONS {
            if let Some((child, progress, quality)) = context.use_action(state, action) {
                edges.push(Edge {
                    child: self.get_id_or_insert(child.template),
                    cp_change: child.cp as i16 - cp as i16,
                    progress,
                    quality,
                });
                children.push(child);
            }
        }
        self.nodes[id].max_cp = cp;
        self.nodes[id].edges = edges;

        for child in children {
            let child_cp = child.cp.next_multiple_of(2);
            for template in child.template.rounding_variants() {
                let child_id = self.get_id_or_insert(template);
                if child_cp > self.nodes[child_id].max_cp {
                    (self.queue).push((template.group_id(), child_cp, child_id));
                }
            }
        }
    }

    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    pub fn get_id(&self, template: Template) -> Option<usize> {
        self.ids.get(&template).copied()
    }

    fn get_id_or_insert(&mut self, template: Template) -> usize {
        *self.ids.entry(template).or_insert_with(|| {
            self.nodes.push(Node {
                template,
                max_cp: 0,
                edges: Vec::new(),
            });
            self.nodes.len() - 1
        })
    }

    pub fn groups(&self) -> Vec<Vec<usize>> {
        let mut groups = BTreeMap::<_, Vec<usize>>::new();
        for (id, node) in self.nodes.iter().enumerate() {
            groups.entry(node.template.group_id()).or_default().push(id);
        }
        groups.into_values().collect()
    }
}
