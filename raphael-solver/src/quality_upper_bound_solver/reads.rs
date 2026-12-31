//! Counts which states of the solved table are needed, without changing how the table is solved.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use super::solver::QualityUbSolver;

/// Counts of the search's calls of `quality_upper_bound`, by answer.
#[derive(Default, Debug)]
struct Lookups {
    cannot_finish: AtomicU64,
    below_max_quality: AtomicU64,
    max_quality: AtomicU64,
}

/// One bit for each template and CP value up to `Node::max_cp`, even if the template is already
/// maximal at a lower CP value and the state was not solved.
#[derive(Default, Debug)]
pub struct Reads {
    pub(super) offsets: Vec<usize>,
    bits: Vec<AtomicU64>,
    lookups: Lookups,
}

impl Reads {
    pub fn new(lens: impl Iterator<Item = usize>) -> Self {
        let mut offsets = vec![0];
        offsets.extend(lens.scan(0, |sum, len| {
            *sum += len;
            Some(*sum)
        }));
        let num_bits = offsets[offsets.len() - 1];
        Self {
            offsets,
            bits: (0..=num_bits / 64).map(|_| AtomicU64::new(0)).collect(),
            lookups: Lookups::default(),
        }
    }

    /// Whether every answer was max quality.
    #[cfg(feature = "needed")]
    pub fn all_max_quality(&self) -> bool {
        let Lookups {
            cannot_finish,
            below_max_quality,
            ..
        } = &self.lookups;
        cannot_finish.load(Relaxed) == 0 && below_max_quality.load(Relaxed) == 0
    }

    pub fn looked_up(&self) -> Vec<u64> {
        self.bits.iter().map(|word| word.load(Relaxed)).collect()
    }

    pub fn record(&self, id: usize, index: usize, answer: Option<u16>, max_quality: u16) {
        let bit = self.offsets[id] + index;
        self.bits[bit / 64].fetch_or(1 << (bit % 64), Relaxed);
        let count = match answer {
            None => &self.lookups.cannot_finish,
            Some(quality) if quality < max_quality => &self.lookups.below_max_quality,
            Some(_) => &self.lookups.max_quality,
        };
        count.fetch_add(1, Relaxed);
    }
}

/// How the states that a state needs are found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Closure {
    /// Uses the finished table: a state above the CP value where its template becomes maximal is
    /// replaced by the state at that CP value, and only the edges that `solve_state` reads count.
    /// If the replacement reads more edges, this can be more work than `Recursive`.
    Floor,
    /// What a recursive solver with a memo solves: only the edges that `solve_state` reads count.
    Recursive,
    /// Every edge counts, because the states are marked before any of them is solved.
    AllEdges,
}

#[derive(Default, Debug, Clone, Copy)]
pub(super) struct Work {
    states: u64,
    values: u64,
    edges: u64,
    /// Sum of the number of values of the child curves that are read.
    pushes: u64,
    /// Number of templates with at least one state.
    templates: u64,
    /// Number of parallel steps with at least one state.
    steps: u64,
    /// `states` and `pushes` of each step, divided by the number of threads that can work on it.
    states_8: f64,
    pushes_8: f64,
}

impl Work {
    fn json(&self) -> String {
        let Self {
            states,
            values,
            edges,
            pushes,
            templates,
            steps,
            states_8,
            pushes_8,
        } = self;
        format!(
            "[{states},{values},{edges},{pushes},{templates},{steps},{states_8:.0},{pushes_8:.0}]"
        )
    }
}

#[derive(Default, Clone, Copy)]
struct StateWork {
    edges: u64,
    pushes: u64,
}

impl QualityUbSolver<'_> {
    pub fn curve_counts(&self) -> impl Iterator<Item = usize> {
        (self.graph.nodes().iter())
            .map(|node| (self.context.curve_index(node.max_cp)).map_or(0, |index| index + 1))
    }

    /// The index of the curve that `get_curve` returns.
    fn stored_index(&self, id: usize, index: usize) -> usize {
        index.min(self.solved_templates[id].curves.len() - 1)
    }

    fn num_values(&self, id: usize, index: usize) -> u64 {
        let index = self.stored_index(id, index);
        self.solved_templates[id].curves[index].num_values(&self.context.scale) as u64
    }

    /// Repeats the loop of `solve_state` and calls `visit_child` for each child state.
    fn read_children(
        &self,
        id: usize,
        index: usize,
        mut visit_child: impl FnMut(usize, usize),
    ) -> StateWork {
        let context = &self.context;
        let node = &self.graph.nodes()[id];
        let max_progress = context.settings.max_progress();
        let max_useful_quality = context.max_useful_quality(node.template);
        let cp = context.min_cp() + 2 * index as u16;
        let mut work = StateWork::default();
        for edge in &node.edges {
            let Some(child_cp) = cp.checked_add_signed(edge.cp_change) else {
                continue;
            };
            let missing_progress = context.scale.missing_after(max_progress, edge.progress);
            let quality =
                if let Some(child_index) = context.curve_index(child_cp.next_multiple_of(2)) {
                    visit_child(edge.child, child_index);
                    let stored_index = self.stored_index(edge.child, child_index);
                    let curve = self.solved_templates[edge.child].curves[stored_index];
                    work.edges += 1;
                    work.pushes += curve.num_values(&context.scale) as u64;
                    curve.get(missing_progress, &context.scale)
                } else {
                    (edge.progress != 0 && missing_progress == 0).then_some(0)
                };
            if quality
                .is_some_and(|quality| quality.saturating_add(edge.quality) >= max_useful_quality)
            {
                break;
            }
        }
        work
    }

    /// Calls `visit` for each group and each run of CP values that `precompute` solves together,
    /// last one first.
    pub(super) fn for_each_step_reversed(
        &self,
        mut visit: impl FnMut(&[usize], std::ops::Range<usize>),
    ) {
        let lens: Vec<_> = self.curve_counts().collect();
        for group in self.graph.groups().iter().rev() {
            let num_layers = self.num_independent_layers(group);
            let len = group.iter().map(|&id| lens[id]).max().unwrap_or(0);
            for start in (0..len).step_by(num_layers).rev() {
                visit(group, start..start + num_layers);
            }
        }
    }

    /// `read` returns `None` for a state that is not needed.
    fn count(&self, mut read: impl FnMut(usize, usize) -> Option<StateWork>) -> Work {
        let mut total = Work::default();
        let mut has_state = vec![false; self.graph.nodes().len()];
        self.for_each_step_reversed(|group, indices| {
            let mut step = Work::default();
            for &id in group {
                let states = step.states;
                for index in indices.clone() {
                    let Some(work) = read(id, index) else {
                        continue;
                    };
                    step.states += 1;
                    step.values += self.num_values(id, index);
                    step.edges += work.edges;
                    step.pushes += work.pushes;
                }
                if step.states != states {
                    step.templates += 1;
                    has_state[id] = true;
                }
            }
            if step.states != 0 {
                // `solve_group` gives each thread at least 16 templates.
                let threads = (step.templates / 16).clamp(1, 8) as f64;
                total.states += step.states;
                total.values += step.values;
                total.edges += step.edges;
                total.pushes += step.pushes;
                total.steps += 1;
                total.states_8 += step.states as f64 / threads;
                total.pushes_8 += step.pushes as f64 / threads;
            }
        });
        total.templates = has_state.into_iter().filter(|x| *x).count() as u64;
        total
    }

    /// Returns the needed states as bits, and their work.
    pub(super) fn closure(&self, seeds: &[u64], closure: Closure) -> (Vec<u64>, Work) {
        let offsets = &self.reads.offsets;
        let test = |bits: &[u64], bit: usize| bits[bit / 64] >> (bit % 64) & 1 != 0;
        let needed_index = |id: usize, index: usize| match closure {
            Closure::Floor => self.stored_index(id, index),
            Closure::Recursive | Closure::AllEdges => index,
        };
        let mut bits = vec![0u64; seeds.len()];
        for id in 0..self.graph.nodes().len() {
            for index in 0..offsets[id + 1] - offsets[id] {
                if test(seeds, offsets[id] + index) {
                    let bit = offsets[id] + needed_index(id, index);
                    bits[bit / 64] |= 1 << (bit % 64);
                }
            }
        }
        if closure != Closure::AllEdges {
            // Each state is visited after all states that lead to it.
            let work = self.count(|id, index| {
                let bit = offsets[id] + index;
                let is_needed = bit < offsets[id + 1] && test(&bits, bit);
                is_needed.then(|| {
                    self.read_children(id, index, |id, index| {
                        let bit = offsets[id] + needed_index(id, index);
                        bits[bit / 64] |= 1 << (bit % 64);
                    })
                })
            });
            return (bits, work);
        }
        self.for_each_step_reversed(|group, indices| {
            for &id in group {
                for index in indices.clone() {
                    let bit = offsets[id] + index;
                    if bit < offsets[id + 1] && test(&bits, bit) {
                        let cp = self.context.min_cp() + 2 * index as u16;
                        for edge in &self.graph.nodes()[id].edges {
                            let child_index = (cp.checked_add_signed(edge.cp_change))
                                .and_then(|cp| self.context.curve_index(cp.next_multiple_of(2)));
                            if let Some(child_index) = child_index {
                                let bit = offsets[edge.child] + child_index;
                                bits[bit / 64] |= 1 << (bit % 64);
                            }
                        }
                    }
                }
            }
        });
        // The fill goes from low to high CP and stops at the first maximal state.
        for id in 0..self.graph.nodes().len() {
            let mut found = false;
            for bit in offsets[id] + self.stored_index(id, usize::MAX)..offsets[id + 1] {
                if found {
                    bits[bit / 64] &= !(1 << (bit % 64));
                }
                found |= test(&bits, bit);
            }
        }
        let work = self.count(|id, index| {
            let bit = offsets[id] + index;
            (bit < offsets[id + 1] && test(&bits, bit))
                .then(|| self.read_children(id, index, |_, _| {}))
        });
        (bits, work)
    }

    /// Call this after the search.
    pub fn count_reads(&self) -> String {
        let looked_up = self.reads.looked_up();
        let mut initial = vec![0; looked_up.len()];
        let initial_id = self.graph.get_id(self.initial_state.template).unwrap();
        let initial_index = self.context.curve_index(self.initial_state.cp).unwrap();
        let bit = self.reads.offsets[initial_id] + initial_index;
        initial[bit / 64] = 1 << (bit % 64);
        let all: Vec<_> = (looked_up.iter().zip(&initial))
            .map(|(a, b)| a | b)
            .collect();

        let solved = self.count(|id, index| {
            (index < self.solved_templates[id].curves.len())
                .then(|| self.read_children(id, index, |_, _| {}))
        });
        assert_eq!(solved.states, self.stats.states as u64);
        assert_eq!(solved.values, self.stats.values as u64);
        let direct = (looked_up.iter().map(|word| u64::from(word.count_ones()))).sum::<u64>();
        let Lookups {
            cannot_finish,
            below_max_quality,
            max_quality,
        } = &self.reads.lookups;
        let mut json = format!(
            "\"lookups\":[{},{},{}],\"direct\":{direct},\"layers\":{},\"templates\":{},\"units\":{},\"solved\":{}",
            cannot_finish.load(Relaxed),
            below_max_quality.load(Relaxed),
            max_quality.load(Relaxed),
            self.reads.offsets[self.graph.nodes().len()],
            self.graph.nodes().len(),
            self.context.scale.num_units(),
            solved.json(),
        );
        for (name, closure) in [("floor", Closure::Floor), ("recursive", Closure::Recursive)] {
            json += &format!(
                ",\"{name}\":[{},{}]",
                self.closure(&initial, closure).1.json(),
                self.closure(&all, closure).1.json()
            );
        }
        json += &format!(
            ",\"all_edges\":{}",
            self.closure(&initial, Closure::AllEdges).1.json()
        );
        json
    }
}
