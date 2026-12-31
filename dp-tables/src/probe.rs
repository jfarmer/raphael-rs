//! Counts of the moves and rows of a filled table. This is for an experiment and not for merging.
use crate::{
    Growing, Node, Points,
    graph::NodeId,
    stages::{Move, Packed, without_beaten},
};
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHasher};
use std::{collections::BTreeMap, hash::Hasher};

/// A move with two outcomes counts twice.
#[derive(Clone, Debug, Default)]
pub struct MoveCounts {
    pub layers: usize,
    pub width: usize,
    pub rows: usize,
    pub moves: usize,
    /// Without the moves that another one with the same child beats.
    pub unbeaten: usize,
    /// Classes of rows that are equal at these prices, and the moves of one row of each class.
    pub classes: usize,
    pub class_moves: usize,
    pub rounds: usize,
    /// Rows with different cells in the filled layers, and their moves.
    pub distinct: usize,
    pub distinct_moves: usize,
    /// The moves of the sampled rows.
    pub sampled: usize,
    /// Those that no other single move beats in every cell of the filled layers.
    pub needed: usize,
    /// Those that are the best one in at least one cell. The first one of equal moves counts.
    pub best: usize,
    /// The sums over the layers in which the sampled moves have the budget: all, and those that no other
    /// single move beats in the layer.
    pub layer_sampled: usize,
    pub layer_needed: usize,
    /// The sampled moves that are left without those that another move with a better child beats. The
    /// cells confirm each case that counts.
    pub by_child: usize,
    /// The same without children that differ in the second part of `Parts`.
    pub by_child_same_second: usize,
    /// For each set of parts in which the better child has more: the pairs of moves, and how many of
    /// them the cells refute.
    pub claims: BTreeMap<u8, [usize; 2]>,
}

/// The parts of a node that make it better if they grow, and the rest.
pub type Parts = ([u8; 8], u64);

type Part = (u32, u16, u16, u16, bool, i32);

fn size<W: Copy>(m: &Move<W>) -> usize {
    m.as_slice().len()
}

/// The moves of a row with the class of each child, without the beaten ones, in one order.
fn key(moves: &[Move<i32>], class: &[u32]) -> Vec<(Part, Option<Part>)> {
    let part = |i: usize, m: &Move<i32>| {
        let (packed, _) = m.as_slice().get(i)?;
        let child = class[packed.child.row() as usize];
        let ends = packed.child.ends();
        Some((
            child,
            packed.cost,
            packed.needs,
            packed.cover,
            ends,
            packed.weight,
        ))
    };
    let parts = moves
        .iter()
        .map(|m| (part(0, m).expect("a move has an outcome"), part(1, m)));
    let all: Vec<_> = parts.collect();
    let beats = |a: &Part, b: &Part| {
        (a.0, a.1) == (b.0, b.1) && a.2 <= b.2 && a.3 >= b.3 && a.4 >= b.4 && a.5 >= b.5
    };
    let is_beaten = |i: usize| {
        let (m, None) = &all[i] else { return false };
        (all.iter().enumerate()).any(|(j, (other, second))| {
            j != i && second.is_none() && beats(other, m) && (j < i || !beats(m, other))
        })
    };
    let mut kept: Vec<_> = (0..all.len())
        .filter(|&i| !is_beaten(i))
        .map(|i| all[i])
        .collect();
    kept.sort_unstable();
    kept.dedup();
    kept
}

fn count<T>(parts: &[(T, Option<T>)]) -> usize {
    parts.iter().map(|m| 1 + usize::from(m.1.is_some())).sum()
}

impl<N: Node> Growing<N, Points> {
    /// The largest difference between two values in one layer, and the same if every value below `floor`
    /// is raised to it.
    pub fn layer_ranges(&self, floor: i32) -> [i64; 2] {
        const LEAST: i32 = -500_000_000;
        let table = self.table();
        let places = self.plan.rows.nodes.iter().map(|&node| {
            let place = self.plan.rows.place(node);
            place.expect("a node with a row has a place").index
        });
        let places: Vec<_> = places.collect();
        let layers = (0..table.filled_layers()).into_par_iter().map(|layer| {
            let cells = (places.iter())
                .flat_map(|&row| (0..=self.plan.most_demand).map(move |demand| (row, demand)));
            let values = cells.filter_map(|(row, demand)| table.cell(layer, row, demand));
            let bounds = values.filter(|&value| value > LEAST);
            let start = (i32::MAX, i32::MIN);
            let (least, most) = bounds.fold(start, |(a, b), v| (a.min(v), b.max(v)));
            if least > most {
                return [0; 2];
            }
            let range = |least: i32| i64::from(most) - i64::from(least.min(most));
            [range(least), range(least.max(floor))]
        });
        layers.reduce(|| [0; 2], |a, b| [a[0].max(b[0]), a[1].max(b[1])])
    }

    pub fn count_moves(&self, parts: impl Fn(&N) -> Parts) -> MoveCounts {
        const LEAST: i32 = -500_000_000;
        let plan = &self.plan;
        let table = self.table();
        let rows = plan.rows.nodes.len();
        let layers = table.filled_layers();
        let width = plan.most_demand + 1;
        let all: Vec<Vec<Move<i32>>> = (0..rows)
            .map(|row| plan.moves.with_edges(row).collect())
            .collect();
        let unbeaten: Vec<_> = (all.par_iter())
            .map(|moves| without_beaten(moves, plan.complete, plan.cells))
            .collect();
        let sum = |all: &[Vec<Move<i32>>]| all.iter().flatten().map(size).sum::<usize>();
        let mut counts = MoveCounts {
            layers,
            width,
            rows,
            moves: sum(&all),
            unbeaten: sum(&unbeaten),
            ..MoveCounts::default()
        };

        let mut class = vec![0; rows];
        let mut found = 1;
        loop {
            counts.rounds += 1;
            let keys: Vec<_> = (unbeaten.par_iter().zip(&class))
                .map(|(moves, &old)| (old, key(moves, &class)))
                .collect();
            let mut ids = FxHashMap::default();
            let mut moves = 0;
            let mut next = Vec::with_capacity(rows);
            for key in &keys {
                let id = ids.len() as u32;
                next.push(*ids.entry(key).or_insert_with(|| {
                    moves += count(&key.1);
                    id
                }));
            }
            let stable = ids.len() == found;
            found = ids.len();
            class = next;
            if stable {
                counts.class_moves = moves;
                break;
            }
        }
        counts.classes = found;

        let cell = |layer: usize, row: usize, demand: usize| {
            let place = plan.rows.place(plan.rows.nodes[row]);
            let index = place.expect("a node with a row has a place").index;
            let cell = table.cell(layer, index, demand);
            cell.expect("the table has every demand")
        };
        let nodes = plan.rows.node_map.nodes();
        let parts: Vec<Parts> = (plan.rows.nodes.iter())
            .map(|&NodeId(node)| parts(&nodes[node as usize]))
            .collect();
        // The parts in which the child of `a` has more, if the outcome is at least as good as `b`.
        let more = |a: &Packed<i32>, b: &Packed<i32>| {
            let is_as_good = a.cost == b.cost
                && a.needs <= b.needs
                && a.cover >= b.cover
                && a.child.ends() >= b.child.ends()
                && a.weight >= b.weight;
            let [(x, rest), (y, other)] = [a, b].map(|m| parts[m.child.row() as usize]);
            let is_better = rest == other && x.iter().zip(y).all(|(&x, y)| x >= y);
            (is_as_good && is_better).then(|| {
                let grown = x.iter().zip(y).enumerate();
                grown.fold(0u8, |set, (i, (&x, y))| set | u8::from(x > y) << i)
            })
        };
        let more = |a: &Move<i32>, b: &Move<i32>| {
            a.as_slice().iter().try_fold(0, |set, (a, _)| {
                let sets = b.as_slice().iter().filter_map(|(b, _)| more(a, b));
                Some(set | sets.min()?)
            })
        };
        let hashes: Vec<_> = (0..rows)
            .into_par_iter()
            .map(|row| {
                let mut hasher = FxHasher::default();
                for layer in 0..layers {
                    for demand in 0..width {
                        hasher.write_i32(cell(layer, row, demand));
                    }
                }
                hasher.finish()
            })
            .collect();
        let mut fewest = FxHashMap::default();
        for (hash, moves) in hashes.into_iter().zip(&unbeaten) {
            let moves: usize = moves.iter().map(size).sum();
            let least = fewest.entry(hash).or_insert(moves);
            *least = moves.min(*least);
        }
        counts.distinct = fewest.len();
        counts.distinct_moves = fewest.values().sum();

        let sampled: Vec<_> = (0..rows)
            .step_by(rows.div_ceil(200))
            .collect::<Vec<_>>()
            .into_par_iter()
            .map(|row| {
                let moves = &all[row];
                let value = |m: &Move<i32>, layer, demand| {
                    let value = plan.value(cell, m, layer, demand);
                    if value < LEAST { i32::MIN } else { value }
                };
                let values: Vec<Vec<i32>> = moves
                    .iter()
                    .map(|m| {
                        let layers = 1..layers;
                        let cells = layers.flat_map(|t| (0..width).map(move |demand| (t, demand)));
                        cells.map(|(t, demand)| value(m, t, demand)).collect()
                    })
                    .collect();
                let needed = |cells: std::ops::Range<usize>| -> usize {
                    let at_least = |a: usize, b: usize| {
                        values[a][cells.clone()]
                            .iter()
                            .zip(&values[b][cells.clone()])
                            .all(|(x, y)| x >= y)
                    };
                    let is_beaten = |i: usize| {
                        (0..moves.len())
                            .any(|j| j != i && at_least(j, i) && (j < i || !at_least(i, j)))
                    };
                    (0..moves.len())
                        .filter(|&i| !is_beaten(i))
                        .map(|i| size(&moves[i]))
                        .sum()
                };
                let cells = (layers - 1) * width;
                let mut claims = BTreeMap::<u8, [usize; 2]>::new();
                let mut by_child = |allowed: u8, counts: bool| -> usize {
                    let left = (0..moves.len()).filter(|&i| {
                        !(0..moves.len()).any(|j| {
                            if j == i {
                                return false;
                            }
                            let Some(set) = more(&moves[j], &moves[i]) else {
                                return false;
                            };
                            let holds = values[j].iter().zip(&values[i]).all(|(x, y)| x >= y);
                            if counts {
                                let claim = claims.entry(set).or_default();
                                claim[0] += 1;
                                claim[1] += usize::from(!holds);
                            }
                            // Two equal moves beat each other, so the first one stays.
                            let is_first = j < i || more(&moves[i], &moves[j]).is_none();
                            holds && set & !allowed == 0 && is_first
                        })
                    });
                    left.map(|i| size(&moves[i])).sum()
                };
                let left = [by_child(u8::MAX, true), by_child(!2, false)];
                let mut sample = MoveCounts {
                    sampled: moves.iter().map(size).sum(),
                    needed: needed(0..cells),
                    by_child: left[0],
                    by_child_same_second: left[1],
                    claims,
                    ..MoveCounts::default()
                };
                for t in 1..layers {
                    let has_budget = |m: &&Move<i32>| {
                        m.as_slice()
                            .iter()
                            .all(|(packed, _)| usize::from(packed.needs) <= t)
                    };
                    sample.layer_sampled +=
                        moves.iter().filter(has_budget).map(size).sum::<usize>();
                    sample.layer_needed += needed((t - 1) * width..t * width);
                }
                let mut is_best = vec![false; moves.len()];
                for i in 0..cells {
                    let mut best = (i32::MIN, None);
                    for (m, values) in values.iter().enumerate() {
                        if values[i] > best.0 {
                            best = (values[i], Some(m));
                        }
                    }
                    if let Some(m) = best.1 {
                        is_best[m] = true;
                    }
                }
                sample.best = (moves.iter().zip(is_best))
                    .filter(|m| m.1)
                    .map(|m| size(m.0))
                    .sum();
                sample
            })
            .collect();
        for sample in sampled {
            counts.sampled += sample.sampled;
            counts.needed += sample.needed;
            counts.best += sample.best;
            counts.layer_sampled += sample.layer_sampled;
            counts.layer_needed += sample.layer_needed;
            counts.by_child += sample.by_child;
            counts.by_child_same_second += sample.by_child_same_second;
            for (set, [all, wrong]) in sample.claims {
                let claim = counts.claims.entry(set).or_default();
                claim[0] += all;
                claim[1] += wrong;
            }
        }
        counts
    }
}
