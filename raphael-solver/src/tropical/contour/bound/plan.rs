use super::{
    model::{ColumnWidth, Columns, widths},
    reach,
    refusal::{Refusal, Refusals, TableError},
    row::Scale,
    schedule::{Graph, Nodes, PackedRow, Place, RowIndex, Schedule},
    table::QualityMoves,
};
use crate::tropical::contour::policy;
use crate::tropical::{CraftSettings, TABLE_BYTES};
use crate::{AtomicFlag, SolverException};
use dp_tables::{
    strip::Strip,
    table::{Layout, Table},
};
use std::num::NonZeroUsize;

/// Everything that filling a table needs.
pub(super) struct Plan {
    pub(super) schedule: Schedule,
    /// No layer is filled.
    pub(super) table: Table<QualityMoves>,
}

/// A plan that takes at most `TABLE_BYTES` bytes. Only `Plan::fitting` creates one.
pub(super) struct FittingPlan(Plan);

impl Plan {
    // All columns reuse the same effects, simulator transitions and delays.
    pub(super) fn with_columns(
        index: &RowIndex<'_>,
        columns: Columns,
        stop: &AtomicFlag,
    ) -> Result<Self, TableError> {
        let max_progress = index.graph.nodes.settings.max_progress();
        let rows = index.pack_rows(columns).ok_or(Refusal::Unrepresentable)?;
        let target = columns.demand(i32::from(max_progress)) as usize;
        let strips = reach::strips(&rows, target, stop)?;
        Ok(Self::new(index, columns, rows, strips))
    }

    pub(super) fn new(
        index: &RowIndex<'_>,
        columns: Columns,
        rows: Vec<PackedRow>,
        strips: Vec<Strip>,
    ) -> Self {
        let scale = Scale {
            target: index.graph.nodes.settings.max_quality(),
        };
        let last = rows.iter().map(|row| row.limit as usize).collect();
        let layout = Layout::new(strips, last);
        let arcs = rows.into_iter().map(|row| row.arcs).collect();
        let table = Table::new(QualityMoves::new(arcs, scale), layout);
        let layout = table.values().layout();
        let places = index.places.iter().map(|&place| {
            let Place { potential, row } = place?;
            let row = layout.row(row.into());
            Some(Place { potential, row })
        });
        Self {
            schedule: Schedule {
                scale,
                budget: index.budget(),
                columns,
                places: places.collect(),
            },
            table,
        }
    }

    /// The most memory that the plan takes while its table is filled.
    pub(super) fn bytes(&self) -> usize {
        let table = self.table.bytes_to_fill();
        table.saturating_add(self.schedule.bytes())
    }

    pub(super) fn fitting(self) -> Result<FittingPlan, Box<Self>> {
        if self.bytes() <= TABLE_BYTES.0 {
            Ok(FittingPlan(self))
        } else {
            Err(Box::new(self))
        }
    }
}

impl FittingPlan {
    pub(super) fn into_plan(self) -> Plan {
        self.0
    }

    pub(super) fn bytes(&self) -> usize {
        self.0.bytes()
    }

    pub(super) fn column_width(&self) -> ColumnWidth {
        self.0.schedule.columns.width()
    }
}

/// Horizon can ask for the work after every batch of labels, so compute it only once.
pub(super) struct EstimatedPlan {
    plan: FittingPlan,
    work: u64,
}

impl EstimatedPlan {
    pub(super) fn new(plan: FittingPlan) -> Self {
        let work = plan.0.table.work();
        Self { plan, work }
    }

    pub(super) fn work(&self) -> u64 {
        self.work
    }

    pub(super) fn fitting(&self) -> &FittingPlan {
        &self.plan
    }

    pub(super) fn into_fitting(self) -> FittingPlan {
        self.plan
    }
}

pub(super) struct Selection<T> {
    pub(super) accepted: Option<(Nodes, T)>,
    pub(super) refusals: Refusals,
}

// Try single layers before blocks. Return the first plan that `accept` takes.
// `refusals` gets the reason for each table that is refused.
fn choose<T>(
    index: &RowIndex<'_>,
    columns: Columns,
    stop: &AtomicFlag,
    refusals: &mut Refusals,
    accept: &impl Fn(FittingPlan) -> Result<T, (TableError, Box<Plan>)>,
) -> Result<Option<T>, SolverException> {
    let accept = |plan: Plan| {
        plan.fitting()
            .map_err(|plan| (Refusal::TableTooLarge.into(), plan))
            .and_then(accept)
    };
    let mut plan = match Plan::with_columns(index, columns, stop) {
        Ok(plan) => plan,
        Err(error) => {
            refusals.0.push(error.refusal()?);
            return Ok(None);
        }
    };
    for layers in (1..=policy::BLOCK_LAYERS.get()).filter_map(NonZeroUsize::new) {
        plan.table.share(layers);
        match accept(plan) {
            Ok(accepted) => return Ok(Some(accepted)),
            Err((error, refused)) => {
                refusals.0.push(error.refusal()?);
                plan = *refused;
            }
        }
    }
    Ok(None)
}

/// Try the plans in order, until `accept` takes one.
pub(super) fn select<T>(
    settings: CraftSettings,
    stop: &AtomicFlag,
    accept: impl Fn(FittingPlan) -> Result<T, (TableError, Box<Plan>)>,
) -> Result<Selection<T>, SolverException> {
    let mut refusals = Refusals::default();
    let graph = match Graph::compile(*settings, stop) {
        Ok(graph) => graph,
        Err(error) => {
            refusals.0.push(error.refusal()?);
            return Ok(Selection {
                accepted: None,
                refusals,
            });
        }
    };
    let accepted = match graph.index_rows(policy::CP_STEP) {
        Some(index) => {
            let mut accepted = None;
            for width in widths(*settings)? {
                let columns = Columns::new(&settings.simulator_settings, width);
                accepted = choose(&index, columns, stop, &mut refusals, &accept)?;
                if accepted.is_some() {
                    break;
                }
            }
            accepted
        }
        None => {
            refusals.0.push(Refusal::Unrepresentable);
            None
        }
    };
    Ok(Selection {
        accepted: accepted.map(|accepted| (graph.nodes, accepted)),
        refusals,
    })
}

#[cfg(test)]
mod tests {
    use super::super::{PlannedBound, schedule::tests::compile};
    use super::*;
    use crate::tropical::{CheckedSettings, Statistics, tests::settings};
    use dp_tables::strip::W;
    use raphael_sim::Action;
    use std::cell::RefCell;

    /// A plan with `width` columns in every layer.
    fn plan_with_width(settings: CheckedSettings, width: usize) -> Plan {
        let graph = compile(settings);
        let index = graph.index_rows(1).unwrap();
        let columns = Columns::new(&settings.simulator_settings, policy::WIDTHS[0]);
        let rows = index.pack_rows(columns).unwrap();
        let layers = rows.iter().map(|row| row.limit).max().unwrap() + 1;
        let strips = vec![Strip::covering(0, width - 1); layers as usize];
        Plan::new(&index, columns, rows, strips)
    }

    #[test]
    fn a_plan_fits_only_if_there_is_memory_for_it() {
        let settings = settings(&[Action::BasicSynthesis, Action::BasicTouch]);
        let settings = CheckedSettings::new(settings).unwrap();
        for (width, fits) in [(W, true), (1 << 30, false), (1 << (usize::BITS - 1), false)] {
            let plan = plan_with_width(settings, width);
            assert_eq!(plan.fitting().is_ok(), fits, "{width}");
        }
    }

    #[test]
    fn tables_are_tried_from_the_tightest_until_one_is_accepted() {
        let mut settings = settings(&[Action::BasicSynthesis]);
        let sim = &mut settings.simulator_settings;
        // At a width of 1250 the progress needs 12 columns, so one wider table is tried. The
        // durability is enough for the progress, so that a table is planned at every width.
        (sim.base_progress, sim.max_progress, sim.max_durability) = (100, 1_500, 200);
        let tried = RefCell::new(Vec::new());
        let selection = select(
            CraftSettings::new(settings).unwrap(),
            &AtomicFlag::new(),
            |plan| {
                let plan = plan.into_plan();
                let layers = plan.table.values().layout().shared().get();
                tried.borrow_mut().push((plan.schedule.columns, layers));
                Err::<(), _>((Refusal::OutOfMemory.into(), Box::new(plan)))
            },
        )
        .unwrap();
        let mut expected = Vec::new();
        for width in [300, 625, 1250, 2500] {
            let columns = Columns::new(&settings.simulator_settings, width);
            expected.extend([1, 2, 3].map(|layers| (columns, layers)));
        }
        let refusals = vec![Refusal::OutOfMemory; expected.len()];
        assert_eq!(tried.into_inner(), expected);
        assert!(selection.accepted.is_none());
        assert_eq!(selection.refusals.0, refusals);
    }

    #[test]
    fn a_table_that_does_not_fit_in_memory_is_replaced() {
        let settings = settings(&[Action::BasicSynthesis, Action::BasicTouch]);
        let settings = CraftSettings::new(settings).unwrap();
        let stop = AtomicFlag::new();
        let planned = || PlannedBound::new(settings, &stop).unwrap();
        let build = |planned: PlannedBound| {
            let mut stats = Statistics::default();
            let (bound, refusals) = planned.build(&stop, &mut stats).unwrap();
            assert_eq!(refusals.0, []);
            let bound = bound.table().unwrap();
            let cells = bound.table.rows().flat_map(|(_, _, cells)| cells);
            (cells.collect::<Vec<_>>(), stats.bound_values)
        };
        let mut too_large = planned();
        let (_, estimated) = too_large.first.accepted.as_mut().unwrap();
        let FittingPlan(plan) = &mut estimated.plan;
        plan.table = plan_with_width(*settings, 1 << (usize::BITS - 1)).table;
        assert!(build(too_large) == build(planned()));
    }
}
