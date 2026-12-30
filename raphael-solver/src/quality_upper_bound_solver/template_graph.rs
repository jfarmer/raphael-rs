use std::collections::BinaryHeap;

use dp_tables::{Graph, Outcomes};
use rustc_hash::FxHashMap;

use crate::{SolverException, actions::FULL_SEARCH_ACTIONS};

use super::{
    solver::QualityUbSolverContext,
    state::{ReducedState, Template},
};

/// An action that turns one template into another.
#[derive(Debug, Clone, Copy)]
pub struct Edge {
    pub cp_change: i16,
    pub progress: u16,
    pub quality: u16,
}

#[derive(Debug)]
struct Node {
    template: Template,
    /// The highest CP that a reachable state with this template can have.
    max_cp: u16,
    edges: Vec<Outcomes<(u32, Edge)>>,
}

/// All reachable templates, connected by actions.
#[derive(Debug, Default)]
pub struct TemplateGraph {
    nodes: Vec<Node>,
    ids: FxHashMap<Template, usize>,
    pending: BinaryHeap<([u8; 4], u16, usize)>,
}

impl TemplateGraph {
    pub fn explore(
        initial_state: ReducedState,
        context: &QualityUbSolverContext,
    ) -> Result<Self, SolverException> {
        let mut graph = Self::default();
        graph.reach(initial_state)?;
        while let Some((_, cp, id)) = graph.pending.pop() {
            if context.interrupt_signal.is_set() {
                return Err(SolverException::Interrupted);
            }
            if cp < graph.nodes[id].max_cp {
                continue;
            }
            let template = graph.nodes[id].template;
            let state = ReducedState { cp, template };

            let mut edges = Vec::new();
            graph.reach(context.use_virtual_ticker(state))?;
            for action in FULL_SEARCH_ACTIONS {
                if let Some((child, progress, quality)) = context.use_action(state, action) {
                    let edge = Edge {
                        cp_change: child.cp as i16 - cp as i16,
                        progress,
                        quality,
                    };
                    edges.push(Outcomes::Single((graph.reach(child)?, edge)));
                }
            }
            graph.nodes[id].edges = edges;
        }
        Ok(graph)
    }

    pub fn into_graph(self) -> (Graph<Template, Edge>, impl Fn(Template) -> u16) {
        let mut templates = Vec::with_capacity(self.nodes.len());
        let mut limits = Vec::with_capacity(self.nodes.len());
        let mut moves = Vec::with_capacity(self.nodes.len());
        for node in self.nodes {
            templates.push(node.template);
            limits.push(node.max_cp / 2);
            moves.push(node.edges);
        }
        let limit = move |template: Template| limits[self.ids[&template]];
        (Graph::from_moves(templates, moves), limit)
    }

    fn reach(&mut self, child: ReducedState) -> Result<u32, SolverException> {
        let cp = child.cp.next_multiple_of(2);
        let id = self.offer(child.template, cp);
        if let Some(other) = child.template.rounded_down() {
            self.offer(other, cp);
        }
        u32::try_from(id).map_err(|_| SolverException::SearchQueueCapacityExceeded)
    }

    fn offer(&mut self, template: Template, cp: u16) -> usize {
        let id = *self.ids.entry(template).or_insert_with(|| {
            self.nodes.push(Node {
                template,
                max_cp: 0,
                edges: Vec::new(),
            });
            self.nodes.len() - 1
        });
        if cp > self.nodes[id].max_cp {
            self.nodes[id].max_cp = cp;
            self.pending.push((template.group_id(), cp, id));
        }
        id
    }
}
