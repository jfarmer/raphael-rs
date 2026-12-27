use super::{
    compressed,
    model::{ColumnWidth, Grid, Specialists, widths},
    reach,
    refusal::{Refusal, Refusals, TableError},
    row::Scale,
    schedule::{Graph, Nodes, Rows, Schedule},
    strip::Strip,
    table,
};
use crate::tropical::CraftSettings;
use crate::tropical::contour::policy;
use crate::{AtomicFlag, SolverException};
use std::num::{NonZeroU16, NonZeroUsize};

/// Everything that filling a table needs. The table keeps only the parts that lookups read. This
/// makes formal verification easier, because a table without its rows cannot be filled again.
pub(super) struct Plan {
    pub(super) schedule: Schedule,
    pub(super) rows: Rows,
    pub(super) sizes: LayerSizes,
}

/// How a table stores its layers.
pub(super) enum Storage {
    /// Each layer on its own, without repeated cells. The size is known only after filling the
    /// table, so `limit` is the most bytes that it can take.
    Compressed {
        limit: usize,
    },
    Blocks(Blocks),
}

/// A plan with a storage that fits in the limits of `policy`. Only `Plan::compressed` and
/// `Plan::in_blocks` create one.
pub(super) struct FittingPlan {
    plan: Plan,
    storage: Storage,
}

impl Plan {
    // All grids reuse the same effects and simulator transitions. Each grid
    // must establish positive delays and fresh storage bounds before filling.
    pub(super) fn for_graph(
        graph: &Graph,
        grid: Grid,
        step: usize,
        stop: &AtomicFlag,
    ) -> Result<Self, TableError> {
        let sim = &graph.nodes.settings.simulator_settings;
        let (budget, places, rows) = graph.pack_rows(grid, step).ok_or(Refusal::Unrepresentable)?;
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
        let sizes = LayerSizes::new(&rows, &schedule.strips)?;
        Some(Self {
            schedule,
            rows,
            sizes,
        })
    }

    #[cfg(test)]
    pub(super) fn with_strip(mut self, strip: Strip) -> Option<Self> {
        self.schedule.strips.fill(strip);
        Self::new(self.schedule, self.rows)
    }

    // The size that decides whether to fill this table. It does not count all memory of the buffers
    // of `fill_layers`: a higher count would refuse tables that fit in memory.
    fn cells(&self, blocks: &Blocks) -> usize {
        let stored = blocks.stored_cells();
        if blocks.store_each_layer() {
            stored
        } else {
            stored.saturating_add(self.sizes.max_recent_live_cells)
        }
    }

    /// Store blocks of `layers` layers.
    pub(super) fn in_blocks(self, layers: NonZeroUsize) -> Result<FittingPlan, Box<Self>> {
        match Blocks::new(&self.schedule.strips, &self.sizes, layers) {
            Some(blocks) if self.cells(&blocks) <= policy::TABLE_CELLS => Ok(FittingPlan {
                plan: self,
                storage: Storage::Blocks(blocks),
            }),
            _ => Err(Box::new(self)),
        }
    }

    /// Store each layer without repeated cells. This refuses a table that cannot fit whatever its
    /// cells are, before any time is spent on filling it.
    pub(super) fn compressed(self) -> Result<FittingPlan, Box<Self>> {
        let limit = table::compressed_buffers(&self)
            .and_then(|buffers| policy::FILL_BYTES.checked_sub(buffers))
            .map(|free| free.min(policy::COMPRESSED_BYTES));
        match limit {
            Some(limit) if compressed::least_bytes(&self, 0) <= limit => Ok(FittingPlan {
                plan: self,
                storage: Storage::Compressed { limit },
            }),
            _ => Err(Box::new(self)),
        }
    }
}

impl FittingPlan {
    pub(super) fn into_parts(self) -> (Plan, Storage) {
        (self.plan, self.storage)
    }

    pub(super) fn is_compressed(&self) -> bool {
        matches!(self.storage, Storage::Compressed { .. })
    }

    pub(super) fn column_width(&self) -> ColumnWidth {
        self.plan.schedule.budget.grid.column_width()
    }

    /// The cells of each row times its arcs, added up over all layers. Filling the table updates a
    /// cell at most once for each arc. This does not count the work of
    /// storing the filled layers.
    fn work(&self) -> u64 {
        let plan = &self.plan;
        // The cells of a row in all layers up to each limit.
        let mut cells = Vec::with_capacity(plan.schedule.strips.len());
        let mut sum = 0;
        for strip in &plan.schedule.strips {
            sum += strip.width() as u64;
            cells.push(sum);
        }
        (plan.rows.filled.iter())
            .map(|row| row.arcs.iter().count() as u64 * cells[row.limit as usize])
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

pub(super) struct LayerSizes {
    // Number of live rows in each layer.
    pub(super) live: Vec<usize>,
    pub(super) longest_delay: NonZeroUsize,
    max_recent_live_cells: usize,
}

impl LayerSizes {
    /// The cells of all live rows.
    fn live_cells(&self, strips: &[Strip]) -> usize {
        let cells = self.live.iter().zip(strips);
        cells.fold(0, |sum, (&live, strip)| sum.saturating_add(live.saturating_mul(strip.width())))
    }

    // At larger budgets the prefix of live rows can only shrink. Each
    // discarded row is inspected once across the whole table.
    fn live(rows: &Rows, t: usize, mut count: usize) -> usize {
        let limit = |i: usize| rows.filled[usize::from(rows.by_id[i])].limit;
        while count != 0 && (limit(count - 1) as usize) < t {
            count -= 1;
        }
        count
    }

    fn new(rows: &Rows, strips: &[Strip]) -> Option<Self> {
        let delays = rows
            .filled
            .iter()
            .flat_map(|row| row.arcs.iter())
            .map(|arc| arc.delay);
        let longest_delay = NonZeroUsize::from(delays.max().unwrap_or(NonZeroU16::MIN));
        let mut live = Vec::with_capacity(strips.len());
        let mut widest_by_remainder = vec![0usize; longest_delay.get()];
        let mut count = rows.by_id.len();
        for (t, strip) in strips.iter().enumerate() {
            count = Self::live(rows, t, count);
            live.push(count);
            let widest = &mut widest_by_remainder[t % longest_delay];
            *widest = (*widest).max(count.checked_mul(strip.width())?);
        }
        let widest = widest_by_remainder.iter().copied().max().unwrap_or(0);
        Some(Self {
            live,
            longest_delay,
            max_recent_live_cells: widest_by_remainder
                .into_iter()
                .fold(widest, usize::saturating_add),
        })
    }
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
    fn new(strips: &[Strip], sizes: &LayerSizes, layers: NonZeroUsize) -> Option<Self> {
        debug_assert_eq!(strips.len(), sizes.live.len());
        let mut blocks = Self {
            layers,
            strips: Vec::new(),
            origins: vec![0],
        };
        let mut block_rows = Vec::new();
        for (t, (&strip, &count)) in strips.iter().zip(&sizes.live).enumerate() {
            if blocks.index(t) == blocks.strips.len() {
                // The first layer of a block has the most live rows.
                blocks.strips.push(strip);
                block_rows.push(count);
            } else {
                let block = blocks.strips.last_mut()?;
                *block = block.union(strip);
            }
        }
        for (strip, count) in blocks.strips.iter().zip(block_rows) {
            let origin = *blocks.origins.last()?;
            let total = count.checked_mul(strip.width())?;
            blocks.origins.push(origin.checked_add(total)?);
        }
        Some(blocks)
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
    let plan = match Plan::for_graph(priced, grid, 1, stop) {
        Ok(plan) => plan,
        Err(error) => {
            return Ok(match error.refusal()? {
                Refusal::TableTooLarge => 0,
                _ => policy::GRAPH_LIMIT,
            });
        }
    };
    let layers = NonZeroUsize::new((policy::BLOCK_CP / cp_step) as usize);
    let blocks = layers.and_then(|layers| Blocks::new(&plan.schedule.strips, &plan.sizes, layers));
    let Some(blocks) = blocks else {
        return Ok(0);
    };
    let cells = plan.cells(&blocks).max(1);
    let nodes = policy::TABLE_CELLS as u64 * priced.nodes.by_id().len() as u64 / cells as u64;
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
    let accept = |plan: Plan, layers: NonZeroUsize| {
        plan.in_blocks(layers)
            .map_err(|plan| (Refusal::TableTooLarge.into(), plan))
            .and_then(accept)
    };
    let mut plans = Vec::with_capacity(policy::QUANTA.len());
    for cp_step in policy::QUANTA {
        let grid = Grid {
            cp_step,
            progress_scale,
        };
        let error = match Plan::for_graph(graph, grid, 1, stop) {
            Ok(plan) => match accept(plan, NonZeroUsize::MIN) {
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
            match accept(plan, layers) {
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

/// Try the tightest table, and then the other plans of each graph in order, until `accept` takes
/// one.
pub(super) fn select<T>(
    settings: CraftSettings,
    stop: &AtomicFlag,
    accept: impl Fn(FittingPlan) -> Result<T, (TableError, Box<Plan>)>,
) -> Result<Selection<T>, SolverException> {
    let mut refusals = Refusals::default();
    let mut exact = Graph::compile(*settings, stop, Specialists::Exact, policy::GRAPH_LIMIT);
    if let Ok(graph) = exact {
        // The finest CP step whose table is not too large. All tables are without repeated cells.
        let [fine, coarse] = policy::QUANTA;
        for (cp_step, step, limited) in [(fine, 8, true), (coarse, 4, false)] {
            let grid = Grid {
                cp_step,
                progress_scale: policy::WIDTHS[0],
            };
            let mut plan = Plan::for_graph(&graph, grid, step, stop);
            if matches!(plan, Err(TableError::Refused(Refusal::Unrepresentable))) {
                log::debug!("beam choice refused step {step} cp {cp_step}");
                plan = Plan::for_graph(&graph, grid, 1, stop);
            }
            let accepted = plan.and_then(|plan| {
                if limited && plan.sizes.live_cells(&plan.schedule.strips) > policy::TABLE_CELLS {
                    return Err(Refusal::TableTooLarge.into());
                }
                let plan = plan.compressed().map_err(|_| Refusal::TableTooLarge)?;
                accept(plan).map_err(|(error, _)| error)
            });
            match accepted {
                Ok(accepted) => {
                    log::debug!("beam choice exact cp {cp_step} limited {limited}");
                    return Ok(Selection {
                        accepted: Some((graph.nodes, accepted)),
                        refusals,
                    });
                }
                Err(error) => refusals.0.push(error.refusal()?),
            }
        }
        exact = Ok(graph);
    }
    log::debug!("beam choice other");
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
    if (exact.as_ref()).is_ok_and(|graph| graph.nodes.by_id().len() > node_limit) {
        exact = Err(Refusal::GraphTooLarge.into());
    }
    let choices = [(Some(exact), exact_widths), (priced, &all_widths[..])];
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
mod eight_tests {
    use super::*;
    use crate::tropical::tests::settings;
    use raphael_sim::Action;

    #[test]
    fn eight_layers_at_once_give_the_same_table() {
        use super::super::table::{Lookup, STEP, Table};
        let mut compared = 0;
        let mut exact = [0; 2];
        for (actions, cp, durability, adversarial) in [
            (vec![Action::MasterMend, Action::Observe], 150, 35, false),
            (vec![Action::MasterMend, Action::Observe], 150, 35, true),
            (vec![Action::TricksOfTheTrade, Action::HeartAndSoul, Action::Innovation], 110, 25, false),
            (vec![Action::QuickInnovation, Action::HeartAndSoul, Action::WasteNot, Action::PreparatoryTouch], 130, 30, true),
        ] {
            let mut s = settings(&actions);
            for action in [Action::BasicSynthesis, Action::BasicTouch, Action::Veneration, Action::Groundwork, Action::GreatStrides, Action::ByregotsBlessing] {
                s.simulator_settings.allowed_actions = s.simulator_settings.allowed_actions.add(action);
            }
            s.simulator_settings.max_cp = cp;
            s.simulator_settings.max_durability = durability;
            s.simulator_settings.max_progress = 1900;
            s.simulator_settings.max_quality = 20000;
            s.simulator_settings.base_progress = 250;
            s.simulator_settings.base_quality = 260;
            s.simulator_settings.adversarial = adversarial;
            let settings = CraftSettings::new(s).unwrap();
            let stop = AtomicFlag::new();
            let graph =
                Graph::compile(*settings, &stop, Specialists::Exact, policy::GRAPH_LIMIT).unwrap();
            let build = |step, compressed| {
                let plan = Plan::for_graph(&graph, Grid::FINEST, step, &stop).unwrap();
                let plan = if compressed { plan.compressed() } else { plan.in_blocks(NonZeroUsize::MIN) };
                Table::build(plan.ok().unwrap(), &stop).ok().unwrap()
            };
            let old = build(1, false);
            let plan = Plan::for_graph(&graph, Grid::FINEST, 1, &stop).unwrap();
            let all = Strip::covering(0, plan.schedule.budget.demand(1900) as usize);
            // The cells that a walk from the root reaches.
            let size = all.width();
            let layers = plan.schedule.strips.len();
            let mut reached = vec![false; plan.rows.filled.len() * layers * size];
            let at = |row: usize, t: usize, demand: usize| (row * layers + t) * size + demand;
            let last = plan.schedule.budget.demand(1900) as usize;
            let root = usize::from(plan.rows.by_id[0]);
            reached[at(root, plan.rows.filled[root].limit as usize, last)] = true;
            for t in (0..layers).rev() {
                for (i, row) in plan.rows.filled.iter().enumerate() {
                    for demand in 1..=last {
                        if reached[at(i, t, demand)] {
                            for a in row.arcs.iter().filter(|a| usize::from(a.start) <= t) {
                                let next = demand.saturating_sub(a.added.gain.into());
                                reached[at(a.child.into(), t - usize::from(a.delay.get()), next)] = true;
                            }
                        }
                    }
                }
            }
            let by_id = plan.rows.by_id.clone();
            let plan = plan.with_strip(all).unwrap().in_blocks(NonZeroUsize::MIN).ok().unwrap();
            let reference = Table::build(plan, &stop).ok().unwrap();
            println!("{} nodes, {} layers", old.schedule().places.len(), old.schedule().strips.len());
            for new in [build(1, true), build(STEP, false), build(STEP, true)] {
                let (a, b) = (old.schedule(), new.schedule());
                for (i, (p, q)) in a.places.iter().zip(&b.places).enumerate() {
                    assert_eq!(p.is_some(), q.is_some(), "{i}");
                    let (Some(p), Some(q)) = (p, q) else { continue };
                    assert_eq!(p.potential.phase, q.potential.phase);
                    let y = p.row.limit() as i32 - p.potential.offset;
                    assert_eq!(y, q.row.limit() as i32 - q.potential.offset, "{i}");
                    for y in 0..=y {
                        let (t, u) = ((y + p.potential.offset) as usize, (y + q.potential.offset) as usize);
                        for demand in 0..=a.budget.demand(1900) as usize {
                            if !reached[at(by_id[p.row.index()].into(), t, demand)] {
                                continue;
                            }
                            let read = |table: &Table, t, row| table.read(t, Lookup { row, demand, earned: 0 });
                            let [least, value, most] = [read(&reference, t, p.row), read(&new, u, q.row), read(&old, t, p.row)];
                            assert!(least == value && value == most, "{i} {y} {demand} {least:?} {value:?} {most:?}");
                            compared += 1;
                            exact[0] += u32::from(value == least);
                            exact[1] += u32::from(most == least);
                        }
                    }
                }
            }
        }
        println!("compared {compared} cells, {exact:?} equal the reference in the new and the old table");
    }
}
