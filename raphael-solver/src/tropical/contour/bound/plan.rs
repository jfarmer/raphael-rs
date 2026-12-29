use super::{
    model::{ColumnWidth, Grid, widths},
    reach,
    refusal::{Refusal, Refusals, TableError},
    row::Scale,
    schedule::{Graph, Nodes, PackedRows, Place, Schedule},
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
    // All grids reuse the same effects and simulator transitions. Each grid
    // must establish positive delays and fresh storage bounds before filling.
    pub(super) fn for_graph(
        graph: &Graph,
        grid: Grid,
        stop: &AtomicFlag,
    ) -> Result<Self, TableError> {
        let sim = &graph.nodes.settings.simulator_settings;
        let packed = graph.pack_rows(grid).ok_or(Refusal::Unrepresentable)?;
        let target = packed.budget.demand(i32::from(sim.max_progress)) as usize;
        let strips = reach::strips(&packed.rows, target, stop)?;
        let scale = Scale {
            target: sim.max_quality,
        };
        Ok(Self::new(packed, strips, scale))
    }

    pub(super) fn new(packed: PackedRows, strips: Vec<Strip>, scale: Scale) -> Self {
        let PackedRows {
            budget,
            places,
            rows,
        } = packed;
        let last = rows.iter().map(|row| row.limit as usize).collect();
        let layout = Layout::new(strips, last);
        let table = Table::new(QualityMoves::new(rows, scale), layout);
        let layout = table.values().layout();
        let places = places.into_iter().map(|place| {
            let Place { potential, row } = place?;
            let row = layout.row(row.into());
            Some(Place { potential, row })
        });
        Self {
            schedule: Schedule {
                scale,
                budget,
                places: places.collect(),
            },
            table,
        }
    }

    pub(super) fn share(&mut self, layers: NonZeroUsize) {
        self.table.share(layers);
    }

    /// The most memory that the plan takes while its table is filled.
    pub(super) fn bytes(&self) -> usize {
        let table = self.table.bytes_to_fill();
        table.saturating_add(self.schedule.bytes())
    }

    pub(super) fn fitting(self) -> Result<FittingPlan, Box<Self>> {
        if self.bytes() <= TABLE_BYTES {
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
        self.0.schedule.budget.grid.column_width()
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
    graph: &Graph,
    progress_scale: i32,
    stop: &AtomicFlag,
    refusals: &mut Refusals,
    accept: &impl Fn(FittingPlan) -> Result<T, (TableError, Box<Plan>)>,
) -> Result<Option<T>, SolverException> {
    let accept = |plan: Plan| {
        plan.fitting()
            .map_err(|plan| (Refusal::TableTooLarge.into(), plan))
            .and_then(accept)
    };
    let grid = Grid {
        cp_step: policy::CP_STEP,
        progress_scale,
    };
    let mut plan = match Plan::for_graph(graph, grid, stop) {
        Ok(plan) => plan,
        Err(error) => {
            refusals.0.push(error.refusal()?);
            return Ok(None);
        }
    };
    for layers in (1..=policy::BLOCK_LAYERS.get()).filter_map(NonZeroUsize::new) {
        plan.share(layers);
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
    match Graph::compile(*settings, stop) {
        Ok(graph) => {
            for width in widths(*settings)? {
                if let Some(accepted) = choose(&graph, width, stop, &mut refusals, &accept)? {
                    return Ok(Selection {
                        accepted: Some((graph.nodes, accepted)),
                        refusals,
                    });
                }
            }
        }
        Err(error) => refusals.0.push(error.refusal()?),
    }
    Ok(Selection {
        accepted: None,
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
        let grid = Grid {
            cp_step: 1,
            progress_scale: policy::WIDTHS[0],
        };
        let packed = compile(settings).pack_rows(grid).unwrap();
        let layers = packed.rows.iter().map(|row| row.limit).max().unwrap() + 1;
        let strips = vec![Strip::covering(0, width - 1); layers as usize];
        let scale = Scale {
            target: settings.simulator_settings.max_quality,
        };
        Plan::new(packed, strips, scale)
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
        for actions in [
            &[Action::BasicSynthesis][..],
            &[Action::BasicSynthesis, Action::HeartAndSoul],
        ] {
            let mut settings = settings(actions);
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
                    let grid = plan.schedule.budget.grid;
                    let layers = plan.table.values().layout().shared().get();
                    tried.borrow_mut().push((grid.progress_scale, layers));
                    Err::<(), _>((Refusal::OutOfMemory.into(), Box::new(plan)))
                },
            )
            .unwrap();
            let mut expected = Vec::new();
            for width in [300, 625, 1250, 2500] {
                for layers in [1, 2, 3] {
                    expected.push((width, layers));
                }
            }
            let refusals = vec![Refusal::OutOfMemory; expected.len()];
            assert_eq!(tried.into_inner(), expected);
            assert!(selection.accepted.is_none());
            assert_eq!(selection.refusals.0, refusals);
        }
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
