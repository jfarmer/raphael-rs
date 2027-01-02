//! The Lagrangian dual: the multipliers with the least upper bound, by Kelley's cutting-plane
//! method.
use super::{
    multipliers::{Cut, DualDomain, Multipliers, UNIT},
    subproblem::{Root, Subproblem},
    template_graph::{AFTER_NORMAL, TemplateGraph},
    translation::Missing,
};
use crate::tropical::{
    CellUpdates, SolveContext, TABLE_BYTES,
    horizon::{DEFAULT_HORIZON, MAX_HORIZON, NoAnswer, Reason},
};
use dp_tables::memory::OutOfMemory;
use dp_tables::{BuildError, Refusal};
use raphael_sim::{Effects, SimulationState};
use tropical_algebra::master_problem::{MasterSolution, Unsolved};

const MOST_SUBPROBLEMS: usize = 12;
/// In reward points.
const TOLERANCE: i32 = 2;

pub(super) struct LagrangianDual {
    pub(super) graph: TemplateGraph,
    pub(super) root: Root,
    domain: DualDomain,
    limits: SubproblemLimits,
    /// The limits never drop subproblems if there are at most this many.
    pub(super) least_subproblems: usize,
    pub(super) subproblems: Vec<Subproblem>,
}

pub(super) enum LengthStatus<'a> {
    Impossible,
    Unknown(DualAtLength<'a>),
}

impl LagrangianDual {
    pub(super) fn new(graph: TemplateGraph, limits: SubproblemLimits) -> Result<Self, NoAnswer> {
        let model = &graph.model;
        let sim = &model.settings.simulator_settings;
        let Missing { demand, reward } = model.roles.missing_at_start(sim);
        Ok(Self {
            root: Root {
                state: SimulationState::new(sim),
                places: graph
                    .find(Effects::initial(sim), AFTER_NORMAL)
                    .expect("the graph has its root"),
                demand,
                target: reward * UNIT,
            },
            domain: DualDomain::new(sim).map_err(|Unsolved| Reason::NoBound)?,
            limits,
            least_subproblems: 0,
            subproblems: Vec::with_capacity(limits.subproblems_at(DEFAULT_HORIZON)),
            graph,
        })
    }

    pub(super) fn solve_subproblems_until_one_rules_out(
        &mut self,
        context: &SolveContext<'_>,
        length: u8,
    ) -> Result<LengthStatus<'_>, BuildError> {
        self.drop_excess(length);
        for subproblem in self.subproblems.iter_mut().rev() {
            subproblem.solve_to(context, length)?;
            if subproblem.dual_function(self.root, length) < self.root.target {
                return Ok(LengthStatus::Impossible);
            }
        }
        Ok(LengthStatus::Unknown(self.at_length(length)))
    }

    pub(super) fn solve_subproblems_freeing_oldest(
        &mut self,
        context: &SolveContext<'_>,
        length: u8,
    ) -> Result<DualAtLength<'_>, BuildError> {
        self.drop_excess(length);
        loop {
            let mut subproblems = self.subproblems.iter_mut().rev();
            match subproblems.try_for_each(|subproblem| subproblem.solve_to(context, length)) {
                Ok(()) => return Ok(self.at_length(length)),
                Err(BuildError::Refused(Refusal::OutOfMemory)) => self.free_oldest_subproblem()?,
                Err(error) => return Err(error),
            }
        }
    }

    pub(super) fn at_length(&mut self, length: u8) -> DualAtLength<'_> {
        DualAtLength {
            dual: self,
            length,
            cuts: Vec::new(),
        }
    }

    pub(super) fn add_subproblem(&mut self, multipliers: Multipliers) -> Result<(), BuildError> {
        let subproblem = Subproblem::new(&self.graph, multipliers)?;
        self.subproblems.push(subproblem);
        Ok(())
    }

    fn limit(&self, length: u8) -> usize {
        self.limits
            .subproblems_at(length)
            .max(self.least_subproblems)
    }

    pub(super) fn is_full(&self, length: u8) -> bool {
        self.subproblems.len() >= self.limit(length)
    }

    fn drop_excess(&mut self, length: u8) {
        let excess = self.subproblems.len().saturating_sub(self.limit(length));
        self.subproblems.drain(..excess);
    }

    /// The oldest subproblem has multipliers of zero and excludes the fewest states.
    pub(super) fn free_oldest_subproblem(&mut self) -> Result<(), OutOfMemory> {
        if self.subproblems.len() <= 1 {
            return Err(OutOfMemory);
        }
        self.subproblems.remove(0);
        Ok(())
    }

    pub(super) fn free_lengths_above(&mut self, length: u8) {
        for subproblem in &mut self.subproblems {
            subproblem.table.free_above(length.into());
        }
    }

    pub(super) fn newest_first(&self) -> impl Iterator<Item = &Subproblem> {
        self.subproblems.iter().rev()
    }

    pub(super) fn subproblem_work(&self, length: u8) -> CellUpdates {
        CellUpdates(self.graph.exact.update_count(length.into()))
    }

    pub(super) fn bytes(&self) -> usize {
        let tables = self.subproblems.iter().map(|s| s.table.own_bytes());
        self.graph.bytes + tables.sum::<usize>()
    }
}

/// Every subproblem is solved up to this length.
pub(super) struct DualAtLength<'a> {
    dual: &'a mut LagrangianDual,
    length: u8,
    cuts: Vec<Cut>,
}

pub(super) enum MasterOutcome {
    GapClosed,
    /// The master problem has no solution, or its multipliers are too large or not new.
    NoNewMultipliers,
    Next(Multipliers, MasterSolution<4>),
}

impl DualAtLength<'_> {
    pub(super) fn solved_work(&self) -> CellUpdates {
        let subproblems = self.dual.subproblems.iter();
        CellUpdates(subproblems.map(|s| s.table.update_count()).sum())
    }

    pub(super) fn upper_bound(&self) -> i32 {
        let subproblems = self.dual.subproblems.iter();
        let bounds = subproblems.map(|s| s.dual_function(self.dual.root, self.length));
        bounds.min().unwrap_or(i32::MAX)
    }

    pub(super) fn rules_out(&self) -> bool {
        self.upper_bound() < self.dual.root.target
    }

    pub(super) fn solve_master(&mut self) -> MasterOutcome {
        self.add_cuts();
        let domain = &self.dual.domain;
        let Ok(master) = domain.master_problem(&self.cuts) else {
            return MasterOutcome::NoNewMultipliers;
        };
        let solution = master.solution();
        if self.gap_is_closed(&solution) {
            return MasterOutcome::GapClosed;
        }
        let mut used = self.dual.subproblems.iter().map(|s| s.multipliers);
        match domain.nearest_multipliers(&solution) {
            Some(multipliers) if used.all(|other| other != multipliers) => {
                MasterOutcome::Next(multipliers, solution)
            }
            _ => MasterOutcome::NoNewMultipliers,
        }
    }

    fn add_cuts(&mut self) {
        let dual = &mut *self.dual;
        for subproblem in &mut dual.subproblems {
            for &cut in subproblem.cuts(&dual.graph, dual.root, self.length) {
                if !self.cuts.contains(&cut) {
                    self.cuts.push(cut);
                }
            }
        }
    }

    fn gap_is_closed(&self, lower: &MasterSolution<4>) -> bool {
        let den = i128::from(lower.denominator);
        let upper = i128::from(self.upper_bound().max(0)) * den;
        let gap = upper - i128::from(lower.objective) * i128::from(UNIT);
        // The dual function is not convex if a move has two outcomes. The cuts still propose
        // multipliers, but `lower` can exceed the bound.
        debug_assert!(
            gap >= 0
                || self
                    .dual
                    .graph
                    .model
                    .settings
                    .simulator_settings
                    .adversarial
        );
        gap <= i128::from(TOLERANCE * UNIT) * den
    }

    pub(super) fn add_or_replace_subproblem(
        &mut self,
        context: &SolveContext<'_>,
        multipliers: Multipliers,
        master: &MasterSolution<4>,
    ) -> Result<(), BuildError> {
        let mut added = Subproblem::new(&self.dual.graph, multipliers)?;
        // Drop the old table before filling the new one, which can then use its memory.
        if self.dual.subproblems.len() >= self.dual.least_subproblems
            && let Some(index) = self.subproblem_to_replace(master)
        {
            self.dual.subproblems.remove(index);
        }
        added.solve_to(context, self.length)?;
        self.dual.subproblems.push(added);
        Ok(())
    }

    /// Never the subproblem that bounds the root best.
    fn subproblem_to_replace(&mut self, master: &MasterSolution<4>) -> Option<usize> {
        let LagrangianDual {
            graph,
            root,
            subproblems,
            ..
        } = &mut *self.dual;
        let (root, length) = (*root, self.length);
        let indices = 0..subproblems.len();
        let best = (indices.clone()).min_by_key(|&i| subproblems[i].dual_function(root, length));
        let mut others = indices.filter(|&i| Some(i) != best);
        let slack = others.clone().find(|&i| {
            let cuts = subproblems[i].cuts(graph, root, length);
            cuts.iter().all(|&cut| master.is_slack(cut))
        });
        slack.or_else(|| others.next())
    }
}

/// How many subproblems fit in memory. Together they can have this many lengths.
#[derive(Clone, Copy)]
pub(super) struct SubproblemLimits {
    lengths: usize,
}

impl SubproblemLimits {
    pub(super) fn new(graph: &TemplateGraph) -> Option<Self> {
        let bytes = (graph.exact.cells_per_budget()).saturating_mul(size_of::<i32>());
        Self::for_lengths(TABLE_BYTES / bytes)
    }

    pub(super) fn for_lengths(lengths: usize) -> Option<Self> {
        (lengths > usize::from(DEFAULT_HORIZON)).then_some(Self { lengths })
    }

    pub(super) fn subproblems_at(self, length: u8) -> usize {
        MOST_SUBPROBLEMS.min(self.lengths / (usize::from(length.max(DEFAULT_HORIZON)) + 1))
    }

    // Trade at most one subproblem for more lengths.
    pub(super) fn horizon_with(self, subproblems: usize) -> u8 {
        let keep = subproblems.saturating_sub(1).max(1);
        (self.lengths / keep - 1).min(usize::from(MAX_HORIZON)) as u8
    }

    /// `None` if memory has no room for more lengths than `DEFAULT_HORIZON`.
    pub(super) fn longer_horizon(self) -> Option<u8> {
        let horizon = self.horizon_with(self.subproblems_at(DEFAULT_HORIZON));
        (horizon > DEFAULT_HORIZON).then_some(horizon)
    }
}
