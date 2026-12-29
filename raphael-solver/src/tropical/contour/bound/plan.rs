use super::{
    model::{ColumnWidth, Grid, Specialists, widths},
    reach,
    refusal::{Refusal, Refusals, TableError},
    row::Scale,
    schedule::{Graph, Nodes, PackedRows, Place, Schedule},
    table::QualityMoves,
};
use crate::tropical::CraftSettings;
use crate::tropical::contour::policy;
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
    /// See `PackedRows::counted_limits`.
    pub(super) counted_limits: Vec<usize>,
}

/// A plan whose table and buffers have at most `TABLE_CELLS` cells, without the rows that
/// `PackedRows::counted_limits` leaves out. Filling the table takes at most `TABLE_BYTES` bytes.
/// Only `Plan::fitting` creates one.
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
            counted_limits,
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
            counted_limits: counted_limits.into_iter().map(|l| l as usize).collect(),
            table,
        }
    }

    pub(super) fn share(&mut self, layers: NonZeroUsize) {
        self.table.share(layers);
    }

    /// The cells that filling the table needs, without the stored rows that
    /// `PackedRows::counted_limits` leaves out. They decide the grid.
    fn counted_cells(&self) -> usize {
        let stored = self.table.values().layout();
        let stored = stored.cells_for(self.counted_limits.clone());
        stored.saturating_add(self.table.buffer_cells())
    }

    pub(super) fn fitting(self) -> Result<FittingPlan, Box<Self>> {
        if self.counted_cells() <= policy::TABLE_CELLS && self.table.bytes() <= policy::TABLE_BYTES
        {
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
        self.0.table.bytes()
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

/// The most nodes with which the smallest table of the exact graph is likely to fit.
/// `priced` prices the specialist actions. Both graphs need nearly the same number of cells for
/// each node (within 6% in measurements).
fn exact_node_limit(
    priced: &Graph,
    progress_scale: i32,
    stop: &AtomicFlag,
) -> Result<usize, SolverException> {
    let [.., cp_step] = policy::QUANTA;
    let grid = Grid {
        cp_step,
        progress_scale,
    };
    let mut plan = match Plan::for_graph(priced, grid, stop) {
        Ok(plan) => plan,
        Err(error) => {
            return Ok(match error.refusal()? {
                Refusal::TableTooLarge => 0,
                _ => policy::GRAPH_LIMIT,
            });
        }
    };
    let layers = NonZeroUsize::new((policy::BLOCK_CP / cp_step) as usize);
    plan.share(layers.expect("the largest block has a layer"));
    let nodes = policy::TABLE_CELLS as u64 * priced.nodes.by_id().len() as u64
        / plan.counted_cells().max(1) as u64;
    Ok(nodes.min(policy::GRAPH_LIMIT as u64) as usize)
}

// Try single layers at every CP step before blocks. Blocks at 1 CP give a
// tighter bound than single layers at 2 CP, because a block rounds the
// budget up once per lookup and the CP step rounds it on every arc. They
// also fill twice as many layers, and trying them first was slower overall
// in measurements. Return the first plan that `accept` takes. `refusals` gets
// the reason for each table that is refused.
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
    let mut plans = Vec::with_capacity(policy::QUANTA.len());
    for cp_step in policy::QUANTA {
        let grid = Grid {
            cp_step,
            progress_scale,
        };
        let error = match Plan::for_graph(graph, grid, stop) {
            Ok(plan) => match accept(plan) {
                Ok(accepted) => return Ok(Some(accepted)),
                Err((error, plan)) => {
                    plans.push(*plan);
                    error
                }
            },
            Err(error) => error,
        };
        refusals.0.push(error.refusal()?);
    }
    for mut plan in plans {
        let largest = policy::BLOCK_CP / plan.schedule.budget.grid.cp_step;
        for layers in (2..=largest as usize).filter_map(NonZeroUsize::new) {
            plan.share(layers);
            match accept(plan) {
                Ok(accepted) => return Ok(Some(accepted)),
                Err((error, refused)) => {
                    refusals.0.push(error.refusal()?);
                    plan = *refused;
                }
            }
        }
    }
    Ok(None)
}

/// Try the plans of each graph in order, until `accept` takes one.
pub(super) fn select<T>(
    settings: CraftSettings,
    stop: &AtomicFlag,
    accept: impl Fn(FittingPlan) -> Result<T, (TableError, Box<Plan>)>,
) -> Result<Selection<T>, SolverException> {
    let priced = Specialists::priced(&settings.simulator_settings)
        .map(|priced| Graph::compile(*settings, stop, priced, policy::GRAPH_LIMIT));
    let all_widths = widths(*settings)?;
    let (exact_widths, node_limit) = match &priced {
        // In measurements, wider columns cost more labels than pricing did.
        Some(Ok(graph)) => (
            &policy::WIDTHS[..1],
            exact_node_limit(graph, policy::WIDTHS[0], stop)?,
        ),
        Some(Err(error)) => {
            error.refusal()?;
            (&all_widths[..], policy::GRAPH_LIMIT)
        }
        None => (&all_widths[..], policy::GRAPH_LIMIT),
    };
    let exact = Graph::compile(*settings, stop, Specialists::Exact, node_limit);
    let choices = [(Some(exact), exact_widths), (priced, &all_widths[..])];
    let mut refusals = Refusals::default();
    for (graph, widths) in choices {
        let graph = match graph {
            Some(Ok(graph)) => graph,
            Some(Err(error)) => {
                refusals.0.push(error.refusal()?);
                continue;
            }
            None => continue,
        };
        for &width in widths {
            if let Some(accepted) = choose(&graph, width, stop, &mut refusals, &accept)? {
                return Ok(Selection {
                    accepted: Some((graph.nodes, accepted)),
                    refusals,
                });
            }
        }
    }
    Ok(Selection {
        accepted: None,
        refusals,
    })
}

/// For an experiment: one line for each table that could be chosen, from the finest to the coarsest.
pub(in crate::tropical) fn ledger(settings: CraftSettings, stop: &AtomicFlag) -> Vec<String> {
    let mut lines = Vec::new();
    let mut graphs = vec![("exact", Specialists::Exact)];
    graphs
        .extend(Specialists::priced(&settings.simulator_settings).map(|priced| ("priced", priced)));
    let Ok(all_widths) = widths(*settings) else {
        return lines;
    };
    for (name, specialists) in graphs {
        let Ok(graph) = Graph::compile(*settings, stop, specialists, policy::GRAPH_LIMIT) else {
            lines.push(format!("{name} no-graph"));
            continue;
        };
        let nodes = graph.nodes.by_id().len();
        for &progress_scale in &all_widths {
            let mut small = false;
            for cp_step in policy::QUANTA {
                let grid = Grid {
                    cp_step,
                    progress_scale,
                };
                let Some(packed) = graph.pack_rows(grid) else {
                    lines.push(format!("{name} {progress_scale} {cp_step} unrepresentable"));
                    continue;
                };
                let arcs: usize = packed
                    .rows
                    .iter()
                    .map(|row| row.arcs().iter().count())
                    .sum();
                let longest = packed.rows.iter().flat_map(|row| row.arcs().iter());
                let longest = longest.map(|arc| arc.delay.get()).max().unwrap_or(1) as usize;
                let mut limits = packed.counted_limits.clone();
                limits.sort_unstable_by_key(|&limit| std::cmp::Reverse(limit));
                let Ok(mut plan) = Plan::for_graph(&graph, grid, stop) else {
                    lines.push(format!("{name} {progress_scale} {cp_step} no-plan"));
                    continue;
                };
                let layout = plan.table.values().layout();
                let mut widest = vec![0usize; longest];
                for t in 0..layout.layers() {
                    let live = limits.partition_point(|&limit| limit as usize >= t);
                    widest[t % longest] = widest[t % longest].max(live * layout.needed(t).width());
                }
                let old_buffers = widest.iter().sum::<usize>() + widest.iter().max().unwrap();
                let work = plan.table.work();
                for share in 1..=(policy::BLOCK_CP / cp_step) as usize {
                    if share > 1 {
                        plan.share(NonZeroUsize::new(share).unwrap());
                    }
                    let layout = plan.table.values().layout();
                    let counted = layout.cells_for(plan.counted_limits.clone());
                    let old = counted + if share > 1 { old_buffers } else { 0 };
                    let (cells, bytes) = (layout.cells(), plan.table.bytes());
                    small |= share == 1 && cp_step == 1 && bytes <= 1 << 28;
                    lines.push(format!(
                        "{name} {progress_scale} {cp_step} {share} nodes {nodes} arcs {arcs} layers {} \
                         work {work} cells {cells} counted {counted} old {old} buffers {} bytes {bytes}",
                        layout.layers(),
                        plan.table.buffer_cells(),
                    ));
                }
            }
            if small {
                break;
            }
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::super::{
        PlannedBound,
        schedule::tests::{TOUCHES, adversarial, compile},
    };
    use super::*;
    use crate::tropical::{CheckedSettings, Statistics, tests::settings};
    use dp_tables::strip::W;
    use raphael_sim::{Action, ActionMask};
    use std::cell::RefCell;

    #[test]
    fn price_specialists_only_when_the_exact_table_does_not_fit() {
        let stop = AtomicFlag::new();
        let mut settings = settings(&[]);
        let sim = &mut settings.simulator_settings;
        sim.max_cp = 600;
        sim.max_quality = 20000;
        sim.base_progress = 250;
        sim.base_quality = 250;
        sim.allowed_actions = ActionMask::regular().add(Action::HeartAndSoul);
        let priced = Specialists::priced(sim).unwrap();
        sim.stellar_steady_hand_charges = 3;
        for (max_progress, expected) in [(2500, Specialists::Exact), (16000, priced)] {
            settings.simulator_settings.max_progress = max_progress;
            let settings = CraftSettings::new(settings).unwrap();
            let planned = PlannedBound::new(settings, &stop).unwrap();
            let (bound, _) = planned.build(&stop, &mut Statistics::default()).unwrap();
            let bound = bound.table().unwrap();
            assert_eq!(bound.nodes.relaxation, expected);
            assert!(bound.table.values().layout().shared() > NonZeroUsize::MIN);

            let compile =
                |specialists, node_limit| Graph::compile(*settings, &stop, specialists, node_limit);
            let graph = compile(priced, policy::GRAPH_LIMIT).unwrap();
            let limit = exact_node_limit(&graph, policy::WIDTHS[0], &stop).unwrap();
            assert!(compile(Specialists::Exact, policy::GRAPH_LIMIT).is_ok());
            let fits = compile(Specialists::Exact, limit).is_ok();
            assert_eq!(fits, expected == Specialists::Exact);
        }
    }

    #[test]
    fn the_size_counts_the_rows_with_a_possible_loss_once() {
        let settings = adversarial(&[&TOUCHES[..], &[Action::BasicSynthesis]].concat());
        let grid = Grid {
            cp_step: 1,
            progress_scale: policy::WIDTHS[0],
        };
        let graph = compile(settings);
        let mut plan = Plan::for_graph(&graph, grid, &AtomicFlag::new()).unwrap();
        let limits = graph.pack_rows(grid).unwrap().counted_limits;
        let layout = plan.table.values().layout();
        let strips: Vec<_> = (0..layout.layers()).map(|t| layout.needed(t)).collect();
        let rows = |t| limits.iter().filter(|&&limit| limit as usize >= t).count();
        let cells: usize = (strips.iter().enumerate())
            .map(|(t, strip)| rows(t) * strip.width())
            .sum();
        assert_eq!(plan.counted_cells(), cells + plan.table.buffer_cells());
        assert!(cells < layout.cells());

        plan.share(3.try_into().unwrap());
        let mut cells = rows(0) * strips[0].width();
        for (group, strips) in strips[1..].chunks(3).enumerate() {
            let strip = strips.iter().copied().reduce(Strip::union).unwrap();
            cells += rows(3 * group + 1) * strip.width();
        }
        assert_eq!(plan.counted_cells(), cells + plan.table.buffer_cells());
    }

    /// A plan with `width` columns in every layer, in which no row counts for the choice of the
    /// grid.
    fn plan_with_width(settings: CheckedSettings, width: usize) -> Plan {
        let grid = Grid {
            cp_step: 1,
            progress_scale: policy::WIDTHS[0],
        };
        let mut packed = compile(settings).pack_rows(grid).unwrap();
        packed.counted_limits.clear();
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
            assert_eq!(plan.table.bytes() <= policy::TABLE_BYTES, fits);
            assert_eq!(plan.fitting().is_ok(), fits, "{width}");
        }
        for (more, fits) in [(0, true), (1, false)] {
            let width = 1 << 14;
            let mut plan = plan_with_width(settings, width);
            let layers = plan.table.values().layout().layers();
            let most = (policy::TABLE_CELLS - plan.table.buffer_cells()) / (layers * width);
            plan.counted_limits = vec![layers - 1; most + more];
            assert_eq!(plan.fitting().is_ok(), fits, "{more}");
        }
    }

    #[test]
    fn tables_are_tried_from_the_tightest_until_one_is_accepted() {
        use Specialists::Exact;
        let actions = [Action::BasicSynthesis, Action::HeartAndSoul];
        let priced = Specialists::priced(&settings(&actions).simulator_settings).unwrap();
        let only_exact = vec![(Exact, 300), (Exact, 625), (Exact, 1250), (Exact, 2500)];
        let both = vec![
            (Exact, 300),
            (priced, 300),
            (priced, 625),
            (priced, 1250),
            (priced, 2500),
        ];
        for (actions, widths) in [(&actions[..1], only_exact), (&actions, both)] {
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
                    let budget = plan.schedule.budget;
                    let layers = plan.table.values().layout().shared().get();
                    let Grid {
                        cp_step,
                        progress_scale,
                    } = budget.grid;
                    let table = (budget.specialists, progress_scale, cp_step, layers);
                    tried.borrow_mut().push(table);
                    Err::<(), _>((Refusal::OutOfMemory.into(), Box::new(plan)))
                },
            )
            .unwrap();
            let mut expected = Vec::new();
            for (specialists, width) in widths {
                for (cp_step, layers) in [
                    (1, 1),
                    (2, 1),
                    (1, 2),
                    (1, 3),
                    (1, 4),
                    (1, 5),
                    (1, 6),
                    (2, 2),
                    (2, 3),
                ] {
                    expected.push((specialists, width, cp_step, layers));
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
