use std::num::NonZeroU8;

use rustc_hash::FxHashMap;

use crate::SolverSettings;

use super::state::{ResourceUsage, Template};

/// An action that turns one template into another.
#[derive(Debug, Clone, Copy)]
pub struct Edge {
    /// `None` if the action ends the synthesis.
    pub child: Option<usize>,
    pub steps: u8,
    pub progress: u16,
    pub usage: ResourceUsage,
}

#[derive(Debug)]
pub struct Node {
    pub template: Template,
    /// Empty until `TemplateGraph::add_edges` is called.
    pub edges: Vec<Edge>,
    /// The nodes to use instead of this one if fewer than 8 steps are left, starting at 1 step.
    /// No effect lasts longer than 8 steps.
    limited_ids: [usize; 7],
    /// The node with one less `cuq`, or this node if `cuq` is 0.
    pub rounded_down_id: usize,
}

/// The templates found so far, connected by actions.
#[derive(Debug, Default)]
pub struct TemplateGraph {
    nodes: Vec<Node>,
    ids: FxHashMap<Template, usize>,
}

impl TemplateGraph {
    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    pub fn get_id(&self, template: Template) -> Option<usize> {
        self.ids.get(&template).copied()
    }

    pub fn get_id_or_insert(&mut self, template: Template) -> usize {
        if let Some(id) = self.get_id(template) {
            return id;
        }
        let id = self.nodes.len();
        self.ids.insert(template, id);
        self.nodes.push(Node {
            template,
            edges: Vec::new(),
            limited_ids: [id; 7],
            rounded_down_id: id,
        });
        self.nodes[id].rounded_down_id = self.get_id_or_insert(template.round_down());
        for steps_budget in 1..=7 {
            let limited = template.limit_effects(NonZeroU8::new(steps_budget).unwrap());
            self.nodes[id].limited_ids[usize::from(steps_budget) - 1] =
                self.get_id_or_insert(limited);
        }
        id
    }

    /// Returns the node of the same template with its effects limited to `steps_budget`.
    pub fn limited_id(&self, id: usize, steps_budget: NonZeroU8) -> usize {
        let index = usize::from(steps_budget.get()) - 1;
        (self.nodes[id].limited_ids.get(index).copied()).unwrap_or(id)
    }

    pub fn add_edges(&mut self, id: usize, settings: &SolverSettings) {
        if !self.nodes[id].edges.is_empty() {
            return;
        }
        self.nodes[id].edges = (self.nodes[id].template.transitions(settings))
            .map(|(steps, child, usage)| Edge {
                child: (!child.is_final(&settings.simulator_settings)).then(|| {
                    let template = Template::from_state(child, NonZeroU8::MAX, settings);
                    self.get_id_or_insert(template)
                }),
                steps,
                progress: child.progress,
                usage,
            })
            .collect();
    }
}
