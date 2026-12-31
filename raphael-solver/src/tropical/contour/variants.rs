//! Other ways to prune the new labels, timed and counted on copies (experiment, not for merging).
use super::*;
use crate::probe::{add, clock};
use rustc_hash::FxHashMap;
use std::hint::black_box;
use tropical_algebra::skyline::Kept;

const LANES: usize = 8;

/// No later label of a run covers an earlier one, and of two labels with the same term the one that
/// `order_labels` puts first is first.
fn cp_key(x: &Label) -> ((EffectsKey, u16), u64, u64, u32) {
    (
        x.key(),
        sort_key([
            reversed(x.cp),
            reversed(x.durability),
            reversed(x.quality),
            x.duration,
        ]),
        sort_key([
            0,
            reversed(x.quality.saturating_add(x.unreliable_quality)),
            x.upper,
            0,
        ]),
        x.parent,
    )
}

/// The labels in a run in the order of CP, but below the cap the duration comes after the best
/// quality, so labels with the same CP can still cover earlier ones. `cover` therefore only works
/// if this order is a linear extension of the term, which the term itself guarantees.
fn cover(sorted: impl Iterator<Item = Label>, steps: Steps) -> Vec<Label> {
    let mut out: Vec<Label> = Vec::new();
    let mut kept = Kept::new();
    let mut last = None;
    for label in sorted {
        let key = label.key();
        if last != Some(key) {
            last = Some(key);
            kept.clear();
        }
        let term = label.term(steps);
        if !kept.covers(term) {
            kept.push(term);
            out.push(label);
        }
    }
    out
}

fn packed(x: &Label, index: usize) -> (u64, u64, u32) {
    let EffectsKey(key) = EffectsKey::new(x.effects);
    let state = [x.progress, reversed(x.cp), reversed(x.durability)];
    let [progress, cp, durability] = state;
    (
        key,
        sort_key([progress, cp, durability, reversed(x.quality)]),
        index as u32,
    )
}

/// Order the labels that `packed` does not tell apart.
fn finish_order(order: &mut [(u64, u64, u32)], labels: &[Label]) {
    for same in order.chunk_by_mut(|a, b| (a.0, a.1) == (b.0, b.1)) {
        if same.len() > 1 {
            same.sort_unstable_by_key(|&(.., i)| cp_key(&labels[i as usize]));
        }
    }
}

/// Group by effects with a hash table, then sort only progress, CP and an index.
fn by_class(labels: &[Label]) -> Vec<u32> {
    let mut classes = FxHashMap::<u64, u32>::default();
    let mut keys: Vec<(EffectsKey, u32)> = Vec::new();
    let mut last = None;
    let class_of: Vec<u32> = (labels.iter())
        .map(|x| match last {
            Some((effects, class)) if effects == x.effects => class,
            _ => {
                let new = keys.len() as u32;
                let class = *classes.entry(x.effects.into_bits()).or_insert_with(|| {
                    keys.push((EffectsKey::new(x.effects), new));
                    new
                });
                last = Some((x.effects, class));
                class
            }
        })
        .collect();
    let mut place = vec![0u32; keys.len()];
    for &class in &class_of {
        place[class as usize] += 1;
    }
    keys.sort_unstable();
    let mut start = 0;
    let mut ranges = Vec::with_capacity(keys.len());
    for &(_, class) in &keys {
        let count = std::mem::replace(&mut place[class as usize], start);
        ranges.push(start as usize..(start + count) as usize);
        start += count;
    }
    let mut order = vec![(0u64, 0u32); labels.len()];
    for (i, (x, &class)) in labels.iter().zip(&class_of).enumerate() {
        let at = &mut place[class as usize];
        let state = [
            x.progress,
            reversed(x.cp),
            reversed(x.durability),
            reversed(x.quality),
        ];
        order[*at as usize] = (sort_key(state), i as u32);
        *at += 1;
    }
    for range in ranges {
        let class = &mut order[range];
        class.sort_unstable();
        for same in class.chunk_by_mut(|a, b| a.0 == b.0) {
            if same.len() > 1 {
                same.sort_unstable_by_key(|&(_, i)| cp_key(&labels[i as usize]));
            }
        }
    }
    order.into_iter().map(|(_, i)| i).collect()
}

pub(super) fn time_variants(labels: &[Label], ceiling: Ceiling) {
    let steps = Steps::Same(ceiling);
    add(const { id("v_labels") }, labels.len());
    let mut old = labels.to_vec();
    clock(const { id("v_old_sort") }, || order_labels(&mut old));
    let used = clock(const { id("v_old_cover") }, || {
        skyline::remove_covered(&mut old, steps)
    });
    let mut std = labels.to_vec();
    clock(const { id("v_std_sort") }, || {
        std.sort_unstable_by_key(|label| (label.key(), label.upper, label.parent))
    });
    black_box(&std);
    let mut cp = labels.to_vec();
    clock(const { id("v_cp_sort") }, || {
        cp.sort_unstable_by_key(cp_key)
    });
    let by_cp = clock(const { id("v_cp_cover") }, || {
        cover(cp.iter().copied(), steps)
    });
    assert_eq!(by_cp.len(), used);
    let order = clock(const { id("v_packed_sort") }, || {
        let mut order: Vec<_> = (labels.iter().enumerate())
            .map(|(i, x)| packed(x, i))
            .collect();
        order.sort_unstable();
        finish_order(&mut order, labels);
        order
    });
    let by_packed = clock(const { id("v_packed_cover") }, || {
        cover(order.iter().map(|&(.., i)| labels[i as usize]), steps)
    });
    assert_eq!(by_packed.len(), used);
    let order = clock(const { id("v_class_sort") }, || by_class(labels));
    let by_class = clock(const { id("v_class_cover") }, || {
        cover(order.iter().map(|&i| labels[i as usize]), steps)
    });
    assert_eq!(by_class.len(), used);
    let sum = |v: &[Label]| v.iter().map(|x| u64::from(x.parent)).sum::<u64>();
    let expected = sum(&old[..used]);
    assert_eq!(
        [&by_cp, &by_packed, &by_class].map(|v| sum(v)),
        [expected; 3]
    );
}

pub(super) fn count_prune(labels: &[Label], ceiling: Ceiling) {
    let steps = Steps::Same(ceiling);
    let mut sorted = labels.to_vec();
    order_labels(&mut sorted);
    let mut classes = 0;
    let mut effects = None;
    for run in sorted.chunk_by(|a, b| a.key() == b.key()) {
        if effects != Some(run[0].effects) {
            effects = Some(run[0].effects);
            classes += 1;
        }
        add(const { id("runs") }, 1);
        if run.len() == 1 {
            add(const { id("runs_of_one") }, 1);
        }
        let mut count = |run: &[Label], [covered, removed, scan, later]: [Option<usize>; 4]| {
            let mut kept: Vec<Monomial<4>> = Vec::new();
            for label in run {
                let term = label.term(steps);
                let at = kept.iter().position(|a| a.covers(term));
                let blocks = |at: Option<usize>, len: usize| {
                    at.map_or(len.div_ceil(LANES), |i| i / LANES + 1)
                };
                scan.inspect(|&id| add(id, blocks(at, kept.len())));
                if at.is_some() {
                    covered.inspect(|&id| add(id, 1));
                    continue;
                }
                later.inspect(|&id| add(id, kept.len().div_ceil(LANES)));
                let before = kept.len();
                kept.retain(|&a| !term.covers(a));
                removed.inspect(|&id| add(id, before - kept.len()));
                kept.push(term);
            }
            kept.len()
        };
        let old = count(
            run,
            [
                Some(const { id("arrived_covered") }),
                Some(const { id("removed_later") }),
                Some(const { id("blocks_kept_scan") }),
                Some(const { id("blocks_later_scan") }),
            ],
        );
        let mut run = run.to_vec();
        run.sort_unstable_by_key(cp_key);
        let new = count(
            &run,
            [
                None,
                Some(const { id("removed_later_cp_order") }),
                Some(const { id("blocks_cp_order") }),
                None,
            ],
        );
        assert_eq!(old, new);
    }
    add(const { id("classes") }, classes);
}

/// Count the children that another child of the same batch and length covers.
pub(super) fn count_batches(batches: &[Vec<Label>], ceiling: Ceiling) {
    batches.par_iter().for_each(|batch| {
        add(const { id("generated") }, batch.len());
        let mut left = 0;
        for steps in 1..=3 {
            let mut same: Vec<Label> = (batch.iter().copied())
                .filter(|x| x.action.is_some_and(|action| action.steps() == steps))
                .collect();
            order_labels(&mut same);
            left += skyline::remove_covered(&mut same, Steps::Same(ceiling));
        }
        add(const { id("removable_in_batch") }, batch.len() - left);
    });
}
