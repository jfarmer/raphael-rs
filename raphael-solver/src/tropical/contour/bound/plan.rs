use super::{
    model::{ColumnWidth, Grid, Price, Specialists, widths},
    reach,
    refusal::{Refusal, Refusals, TableError},
    row::{Code, Scale},
    schedule::{Graph, Nodes, Rows, Schedule},
};
use crate::tropical::contour::policy;
use crate::tropical::{CraftSettings, MEMORY};
use crate::{AtomicFlag, SolverException};
use dp_tables::strip::Strip;
use std::{iter, num::NonZeroUsize};

/// Everything that filling a table needs. The table keeps only the parts that lookups read. This
/// makes formal verification easier, because a table without its rows cannot be filled again.
pub(super) struct Plan {
    pub(super) schedule: Schedule,
    pub(super) rows: Rows,
    /// The number of cells of each buffer of `fill_layers`. The last buffer is for layer 0.
    pub(super) buffers: Vec<usize>,
    /// Number of live rows in each layer.
    pub(super) live: Vec<usize>,
    /// The sizes if the table had only the rows of `Rows::counted_limits`.
    counted_sizes: LayerSizes,
    pub(super) blocks: Blocks,
}

/// A plan whose table has at most `TABLE_CELLS` cells, without the rows that `Rows::counted_limits`
/// leaves out. The table and the buffers of `fill_layers` have at most `MEMORY.table()` bytes. Only
/// `Plan::fitting` creates one.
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
        let (budget, places, rows) = graph.pack_rows(grid).ok_or(Refusal::Unrepresentable)?;
        let target = budget.demand(i32::from(sim.max_progress)) as usize;
        let strips = reach::strips(&rows, target, stop)?;
        let schedule = Schedule {
            scale: Scale {
                target: sim.max_quality,
            },
            budget,
            places,
            strips,
        };
        Self::new(schedule, rows).ok_or(TableError::Refused(Refusal::TableTooLarge))
    }

    fn new(schedule: Schedule, rows: Rows) -> Option<Self> {
        let limits: Vec<_> = (rows.by_id.iter())
            .map(|&row| rows.filled[usize::from(row)].limit)
            .collect();
        let longest_delay = rows.longest_delay();
        let live = live_rows(&limits, schedule.strips.len());
        let counted_sizes = LayerSizes::new(&rows.counted_limits, &schedule.strips, longest_delay)?;
        let buffers = buffer_cells(rows.filled.len(), &schedule.strips, longest_delay)?;
        let blocks = Blocks::new(&schedule.strips, &live, NonZeroUsize::MIN)?;
        Some(Self {
            schedule,
            rows,
            buffers,
            live,
            counted_sizes,
            blocks,
        })
    }

    #[cfg(test)]
    pub(super) fn with_strip(mut self, strip: Strip) -> Option<Self> {
        self.schedule.strips.fill(strip);
        Self::new(self.schedule, self.rows)
    }

    pub(super) fn with_blocks(mut self, layers: NonZeroUsize) -> Option<Self> {
        self.blocks = Blocks::new(&self.schedule.strips, &self.live, layers)?;
        Some(self)
    }

    // `fitting` compares this with `TABLE_CELLS`, which decides the grid. It does not count all
    // buffers of `fill_layers`. `bytes` does, and decides whether the table fits in memory.
    fn cells(&self) -> usize {
        let sizes = &self.counted_sizes;
        // This cannot overflow, because `Blocks::new` checked the size with at least as many rows.
        let stored = (self.blocks.rows(&sizes.live))
            .map(|(strip, rows)| rows * strip.width())
            .sum();
        if self.blocks.store_each_layer() {
            stored
        } else {
            stored.saturating_add(sizes.max_recent_live_cells)
        }
    }

    /// The memory of the table and of the buffers of `fill_layers`.
    pub(super) fn bytes(&self) -> usize {
        let cells = self.buffers.iter().copied();
        let cells = cells.fold(self.blocks.stored_cells(), usize::saturating_add);
        cells.saturating_mul(size_of::<Code>())
    }

    pub(super) fn fitting(self) -> Result<FittingPlan, Box<Self>> {
        if self.cells() <= policy::TABLE_CELLS && self.bytes() <= MEMORY.table() {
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

    /// The cells of each row times its arcs, added up over all layers. Filling the table updates a
    /// cell at most once for each arc. This does not count the copies that `store` makes.
    fn work(&self) -> u64 {
        let Self(plan) = self;
        // The cells of a row in all layers up to each limit.
        let mut cells = Vec::with_capacity(plan.schedule.strips.len());
        let mut sum = 0;
        for strip in &plan.schedule.strips {
            sum += strip.width() as u64;
            cells.push(sum);
        }
        (plan.rows.filled.iter())
            .map(|row| row.arcs().iter().count() as u64 * cells[row.limit as usize])
            .sum()
    }
}

/// Horizon can ask for the work after every batch of labels, so compute it only once.
pub(super) struct EstimatedPlan {
    plan: FittingPlan,
    work: u64,
}

impl EstimatedPlan {
    pub(super) fn new(plan: FittingPlan) -> Self {
        let work = plan.work();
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

struct LayerSizes {
    // Number of live rows in each layer.
    live: Vec<usize>,
    max_recent_live_cells: usize,
}

impl LayerSizes {
    /// `limits` are in descending order.
    fn new(limits: &[u32], strips: &[Strip], longest_delay: NonZeroUsize) -> Option<Self> {
        let live = live_rows(limits, strips.len());
        let mut widest_by_remainder = vec![0usize; longest_delay.get()];
        for (t, (strip, count)) in strips.iter().zip(&live).enumerate() {
            let widest = &mut widest_by_remainder[t % longest_delay];
            *widest = (*widest).max(count.checked_mul(strip.width())?);
        }
        let widest = widest_by_remainder.iter().copied().max().unwrap_or(0);
        Some(Self {
            live,
            max_recent_live_cells: widest_by_remainder
                .into_iter()
                .fold(widest, usize::saturating_add),
        })
    }
}

/// The cells of one buffer for each layer that an arc can read, and one for the layer being filled.
/// `fill_layers` uses the buffers in turn, so each must hold the widest of its layers. Return `None`
/// if a size overflows.
fn buffer_cells(rows: usize, strips: &[Strip], longest_delay: NonZeroUsize) -> Option<Vec<usize>> {
    let count = longest_delay.get() + 1;
    (0..count)
        .rev()
        .map(|first| {
            let widths = strips.iter().skip(first).step_by(count);
            rows.checked_mul(widths.map(|strip| strip.width()).max().unwrap_or(0))
        })
        .collect()
}

/// The number of rows that each layer has. `limits` are in descending order.
fn live_rows(limits: &[u32], layers: usize) -> Vec<usize> {
    (0..layers)
        .map(|t| limits.partition_point(|&limit| limit as usize >= t))
        .collect()
}

// Block b stores layers (b - 1) * layers + 1 through b * layers. Each
// stored cell is the maximum over those layers, so it is an upper bound
// for all of them.
pub(super) struct Blocks {
    layers: NonZeroUsize,
    pub(super) strips: Vec<Strip>,
    pub(super) origins: Vec<usize>,
}

impl Blocks {
    fn new(strips: &[Strip], live: &[usize], layers: NonZeroUsize) -> Option<Self> {
        debug_assert_eq!(strips.len(), live.len());
        let mut blocks = Self {
            layers,
            strips: Vec::new(),
            origins: Vec::new(),
        };
        for (t, &strip) in strips.iter().enumerate() {
            if blocks.index(t) == blocks.strips.len() {
                blocks.strips.push(strip);
            } else {
                let block = blocks.strips.last_mut()?;
                *block = block.union(strip);
            }
        }
        let mut origin = 0usize;
        let mut origins = vec![origin];
        for (strip, rows) in blocks.rows(live) {
            origin = origin.checked_add(rows.checked_mul(strip.width())?)?;
            origins.push(origin);
        }
        blocks.origins = origins;
        Some(blocks)
    }

    /// The strip and the number of rows of each block, if layer t has `live[t]` rows.
    fn rows(&self, live: &[usize]) -> impl Iterator<Item = (&Strip, usize)> {
        // The first layer of a block has the most live rows.
        let first_layers = iter::once(0).chain((1..).step_by(self.layers.get()));
        (self.strips.iter().zip(first_layers)).map(|(strip, t)| (strip, live[t]))
    }

    pub(super) fn stored_cells(&self) -> usize {
        self.origins[self.strips.len()]
    }

    pub(super) fn index(&self, t: usize) -> usize {
        t.div_ceil(self.layers.get())
    }

    // Whether the table stores the exact layers.
    pub(super) fn store_each_layer(&self) -> bool {
        self.layers == NonZeroUsize::MIN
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
    let plan = match Plan::for_graph(priced, grid, stop) {
        Ok(plan) => plan,
        Err(error) => {
            return Ok(match error.refusal()? {
                Refusal::TableTooLarge => 0,
                _ => policy::GRAPH_LIMIT,
            });
        }
    };
    let layers = NonZeroUsize::new((policy::BLOCK_CP / cp_step) as usize);
    let Some(plan) = layers.and_then(|layers| plan.with_blocks(layers)) else {
        return Ok(0);
    };
    let nodes =
        policy::TABLE_CELLS as u64 * priced.nodes.by_id().len() as u64 / plan.cells().max(1) as u64;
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
            let Some(planned) = plan.with_blocks(layers) else {
                refusals.0.push(Refusal::TableTooLarge);
                break;
            };
            match accept(planned) {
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
    price: Price,
    graphs: &mut Vec<Graph>,
    stop: &AtomicFlag,
    accept: impl Fn(FittingPlan) -> Result<T, (TableError, Box<Plan>)>,
) -> Result<Selection<T>, SolverException> {
    let mut compile = |specialists, node_limit| {
        let same = |graph: &&Graph| {
            graph.nodes.relaxation == specialists && graph.nodes.by_id().len() <= node_limit
        };
        if let Some(graph) = graphs.iter().find(same) {
            return Ok::<_, TableError>(graph.clone().with_price(price));
        }
        let graph = Graph::compile(*settings, stop, specialists, node_limit)?;
        if price != Price::Cheapest {
            graphs.push(graph.clone());
        }
        Ok(graph.with_price(price))
    };
    let priced = Specialists::priced(&settings.simulator_settings)
        .map(|priced| compile(priced, policy::GRAPH_LIMIT));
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
    let exact = compile(Specialists::Exact, node_limit);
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

#[cfg(test)]
mod tests {
    use super::super::{
        PlannedBound,
        model::Potential,
        schedule::{
            Arc, FillRow, Group, Row,
            tests::{TOUCHES, adversarial, compile},
        },
        tests::small_plan,
    };
    use super::*;
    use crate::tropical::{Statistics, graph::Moves, tests::settings};
    use dp_tables::strip::W;
    use raphael_sim::{Action, ActionMask, Effects};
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
            assert!(bound.table.blocks().count() < bound.table.schedule().strips.len());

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
        let plan = Plan::for_graph(&compile(settings), grid, &AtomicFlag::new()).unwrap();
        let strips = plan.schedule.strips.clone();
        let limits = plan.rows.counted_limits.clone();
        let rows = |t| limits.iter().filter(|&&limit| limit as usize >= t).count();
        let cells: usize = (strips.iter().enumerate())
            .map(|(t, strip)| rows(t) * strip.width())
            .sum();
        assert_eq!(plan.cells(), cells);
        assert!(cells < plan.blocks.stored_cells());

        let plan = plan.with_blocks(NonZeroUsize::new(3).unwrap()).unwrap();
        let mut cells = rows(0) * strips[0].width();
        for (block, strips) in strips[1..].chunks(3).enumerate() {
            let strip = strips.iter().copied().reduce(Strip::union).unwrap();
            cells += rows(3 * block + 1) * strip.width();
        }
        assert_eq!(
            plan.cells(),
            cells + plan.counted_sizes.max_recent_live_cells
        );
    }

    #[test]
    fn only_blocks_of_several_layers_count_recent_layers() {
        let mut single = small_plan();
        assert_eq!(single.cells(), single.blocks.stored_cells());
        single.counted_sizes.max_recent_live_cells = usize::MAX;
        assert!(single.fitting().is_ok());

        let pairs = || small_plan().with_blocks(2.try_into().unwrap()).unwrap();
        let free = policy::TABLE_CELLS - pairs().blocks.stored_cells();
        for (max_recent_live_cells, fits) in [(free, true), (free + 1, false), (usize::MAX, false)]
        {
            let mut plan = pairs();
            plan.counted_sizes.max_recent_live_cells = max_recent_live_cells;
            assert_eq!(plan.fitting().is_ok(), fits, "{max_recent_live_cells}");
        }
    }

    #[test]
    fn the_buffers_count_toward_the_memory_of_a_table() {
        let mut plan = small_plan();
        let stored = plan.blocks.stored_cells();
        for (cells, fits) in [(0, true), (1, false), (usize::MAX - stored, false)] {
            plan.buffers = vec![MEMORY.table() / size_of::<Code>() - stored, cells];
            plan = match plan.fitting() {
                Ok(plan) => {
                    assert!(fits, "{cells}");
                    plan.into_plan()
                }
                Err(plan) => {
                    assert!(!fits, "{cells}");
                    *plan
                }
            };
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
                Price::Cheapest,
                &mut Vec::new(),
                &AtomicFlag::new(),
                |plan| {
                    let plan = plan.into_plan();
                    let budget = plan.schedule.budget;
                    let layers = plan.blocks.layers.get();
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
            let blocks = bound.table.blocks();
            (blocks.collect::<Vec<_>>().concat(), stats.bound_values)
        };
        let mut too_large = planned();
        let (_, estimated) = too_large.first.accepted.as_mut().unwrap();
        let FittingPlan(plan) = &mut estimated.plan;
        *plan.blocks.origins.last_mut().unwrap() = usize::MAX;
        assert!(build(too_large) == build(planned()));
    }

    #[test]
    fn the_cells_of_recent_layers_do_not_wrap() {
        let arc = Arc {
            start: 2,
            delay: 2.try_into().unwrap(),
            child: FillRow::new(0),
            gain: 0,
            quality: 0,
        };
        let rows = Rows {
            filled: vec![Row::new(
                1,
                Group::new(
                    Effects::new(),
                    Potential {
                        phase: 0,
                        offset: 0,
                    },
                ),
                Moves {
                    single: vec![arc],
                    either: Vec::new(),
                },
            )],
            by_id: vec![FillRow::new(0)],
            counted_limits: vec![1],
        };
        let cells = |width| {
            let strips = [Strip::covering(0, width - 1); 2];
            let sizes = LayerSizes::new(&[1], &strips, rows.longest_delay()).unwrap();
            sizes.max_recent_live_cells
        };
        assert_eq!(rows.longest_delay().get(), 2);
        assert_eq!(cells(W), 3 * W);
        assert_eq!(cells(1 << (usize::BITS - 1)), usize::MAX);
    }
}
