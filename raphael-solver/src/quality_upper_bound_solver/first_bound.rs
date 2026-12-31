use bump_scope::BumpPoolGuard;
use rustc_hash::FxHashMap;

use crate::{
    SolverException,
    utils::{QualityCurve, QualityCurveBuilder},
};

use super::{solver::QualityUbSolverContext, template_graph::TemplateGraph};

pub enum FirstBoundError {
    TooMuchWork,
    Solver(SolverException),
}

impl From<SolverException> for FirstBoundError {
    fn from(error: SolverException) -> Self {
        Self::Solver(error)
    }
}

/// Solves only the states that the bound of one state depends on.
pub struct FirstBoundSolver<'main, 'alloc> {
    context: &'main QualityUbSolverContext<'alloc>,
    graph: &'main mut TemplateGraph,
    allocator: BumpPoolGuard<'alloc>,
    curves: FxHashMap<(usize, u16), QualityCurve<'alloc, u16>>,
}

impl<'main, 'alloc> FirstBoundSolver<'main, 'alloc> {
    pub fn new(
        context: &'main QualityUbSolverContext<'alloc>,
        graph: &'main mut TemplateGraph,
    ) -> Self {
        Self {
            context,
            graph,
            allocator: context.allocator.get(),
            curves: FxHashMap::default(),
        }
    }

    pub fn curves(&self) -> impl Iterator<Item = &QualityCurve<'alloc, u16>> {
        self.curves.values()
    }

    /// Fails with `TooMuchWork` once it has solved as many states as there are templates.
    pub fn solve(
        &mut self,
        id: usize,
        cp: u16,
    ) -> Result<QualityCurve<'alloc, u16>, FirstBoundError> {
        if let Some(curve) = self.curves.get(&(id, cp)) {
            return Ok(*curve);
        }
        // Solving a state and resolving a template both go over the same actions once, so this
        // never takes much longer than the graph, which the full table needs in any case.
        while self.curves.len() >= self.graph.nodes().len() {
            if !self.graph.resolve_next(self.context) {
                return Err(FirstBoundError::TooMuchWork);
            }
        }
        self.graph.resolve(id, cp, self.context);
        let node = self.graph.nodes()[id].clone();
        let mut curve_builder = QualityCurveBuilder::new(&self.context.scale);
        let curve = (self.context)
            .solve_state(&node, cp, &mut curve_builder, |id, cp| self.solve(id, cp))?
            .copy_to(&self.allocator);
        self.curves.insert((id, cp), curve);
        Ok(curve)
    }
}
