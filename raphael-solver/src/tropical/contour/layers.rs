//! The labels of one depth and the history of expanded ones.
use super::{Label, QueuedLayer, Steps, expand::Cut, prune, quality_bound::Ceiling};
use crate::tropical::{
    clock,
    layer::{EffectsKey, GROUPS, SMALL_LAYER},
    skyline::{Kept, Skyline},
};
use rayon::prelude::*;
use std::{cmp::Reverse, collections::TryReserveError, sync::Arc};

/// Labels sorted by `Label::key`. Only this module creates them.
#[derive(Default)]
pub(super) struct SortedLabels(Vec<Label>);

impl SortedLabels {
    /// Sort `labels` and remove the dominated ones.
    pub fn new(mut labels: Vec<Label>, ceiling: Ceiling) -> Self {
        prune(&mut labels, ceiling);
        Self(labels)
    }

    /// Merge the two sorted lists of each group of a `Layer`. `Label::key` starts with the
    /// `EffectsKey`, so the groups are in order.
    fn merge(groups: &[(&[Label], &[Label])]) -> Result<Self, TryReserveError> {
        let mut all = groups.iter().flat_map(|(old, new)| old.iter().chain(*new));
        let Some(&first) = all.next() else {
            return Ok(Self::default());
        };
        let count = groups.iter().map(|(old, new)| old.len() + new.len()).sum();
        let mut labels = Vec::new();
        labels.try_reserve_exact(count)?;
        labels.resize(count, first);
        let mut rest = labels.as_mut_slice();
        let mut parts = Vec::with_capacity(groups.len());
        for &(old, new) in groups {
            let (merged, after) = rest.split_at_mut(old.len() + new.len());
            parts.push((old, new, merged));
            rest = after;
        }
        if count <= SMALL_LAYER {
            parts.into_iter().for_each(merge_group);
        } else {
            parts.into_par_iter().for_each(merge_group);
        }
        debug_assert!(labels.is_sorted_by_key(Label::key));
        Ok(Self(labels))
    }

    /// The labels of each group of a `Layer`.
    fn groups(&self) -> [&[Label]; GROUPS] {
        let mut rest = self.0.as_slice();
        std::array::from_fn(|group| {
            let labels;
            (labels, rest) = rest.split_at(rest.partition_point(|a| a.key().0.group() <= group));
            labels
        })
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn as_slice(&self) -> &[Label] {
        &self.0
    }

    /// Keep the `width` best labels and return the others. `width` is not 0. Both are still
    /// sorted. The choice does not depend on the order of the labels.
    pub fn split_off_worst(&mut self, width: usize) -> Result<Self, TryReserveError> {
        let Self(labels) = self;
        let mut worst = Vec::new();
        if labels.len() <= width {
            return Ok(Self(worst));
        }
        let mut ranks = Vec::new();
        ranks.try_reserve_exact(labels.len())?;
        ranks.extend(labels.iter().map(Label::rank));
        let (better, &mut rank, _) = ranks.select_nth_unstable_by_key(width - 1, |&x| Reverse(x));
        let better = better.iter().filter(|&&x| x > rank).count();
        // Two labels with the same rank, key and durability have the same qualities, or one of
        // them covers the other.
        let tie = |label: &Label| (label.key(), label.durability);
        let mut ties: Vec<_> = (labels.iter())
            .filter(|label| label.rank() == rank)
            .map(tie)
            .collect();
        let (_, &mut last, _) = ties.select_nth_unstable(width - better - 1);
        worst.try_reserve_exact(labels.len() - width)?;
        worst.extend(labels.extract_if(.., |label| {
            label.rank() < rank || (label.rank() == rank && tie(label) > last)
        }));
        Ok(Self(worst))
    }
}

/// The labels from the first one whose key is not below `key`. It is usually near the start, so
/// look there first.
fn skip_below(labels: &[Label], key: (EffectsKey, u16)) -> &[Label] {
    let mut size = 1;
    while size < labels.len() && labels[size - 1].key() < key {
        size *= 2;
    }
    let near = &labels[..size.min(labels.len())];
    &labels[near.partition_point(|a| a.key() < key)..]
}

/// Remove the labels that a label of `covering` covers. Both are sorted by `Label::key`.
fn remove_covered(covering: &[Label], labels: &mut Vec<Label>, steps: Steps) {
    debug_assert!(labels.is_sorted_by_key(Label::key));
    let mut rest = covering;
    let mut kept = Kept::new();
    let mut last = None;
    labels.retain(|label| {
        let key = label.key();
        if last != Some(key) {
            last = Some(key);
            rest = skip_below(rest, key);
            kept.clear();
            rest.iter()
                .take_while(|a| a.key() == key)
                .for_each(|a| kept.push(a.term(steps)));
        }
        !kept.covers(label.term(steps))
    });
}

/// `old` and `new` are sorted by `Label::key`, and `merged` has room for both.
fn merge_group((old, new, merged): (&[Label], &[Label], &mut [Label])) {
    let (mut i, mut j) = (0, 0);
    for label in merged {
        if j == new.len() || i < old.len() && old[i].key() <= new[j].key() {
            *label = old[i];
            i += 1;
        } else {
            *label = new[j];
            j += 1;
        }
    }
}

/// Return the labels that `cut` allows and no other label dominates. `waiting` is what
/// `split_off_worst` returned for this depth in the last pass.
pub(super) fn into_sources(
    queued: QueuedLayer<Label>,
    waiting: SortedLabels,
    cut: Cut,
    ceiling: Ceiling,
    expanded: &Expanded,
) -> Result<SortedLabels, TryReserveError> {
    let QueuedLayer { depth, mut layer } = queued;
    let small = layer.count() + waiting.len() <= SMALL_LAYER;
    clock::count(&clock::QUEUED, layer.count() + waiting.len());
    clock::time("cut", || layer.retain(|label| cut.eligible(label.upper, depth)));
    let (last_depth, last) = &expanded.last;
    let last = if last_depth + 1 == depth {
        last.as_slice()
    } else {
        &[]
    };
    let row = |depth| expanded.rows.get(usize::from(depth));
    // This row contains `last`, unless `last` finished it.
    let shorter = (depth.checked_sub(1).and_then(row)).filter(|row| !row.is_empty());
    let shorter = shorter.map_or(last, SortedLabels::as_slice);
    let same = row(depth).map_or(&[][..], SortedLabels::as_slice);
    let steps = Steps::Same(ceiling);
    // An earlier pass compared the waiting labels with each other and with the labels that were
    // expanded before this pass, so only `last` and the new labels can cover them.
    let add_waiting =
        |(mut new, waiting): (Vec<Label>, &[Label])| -> Result<(Vec<Label>, Vec<Label>), TryReserveError> {
            let mut old = Vec::new();
            old.try_reserve_exact(waiting.len())?;
            old.extend((waiting.iter()).filter(|label| cut.eligible(label.upper, depth)));
            clock::time("last", || remove_covered(last, &mut old, Steps::Fewer));
            clock::time("shorter", || remove_covered(shorter, &mut new, Steps::Fewer));
            clock::time("same", || remove_covered(same, &mut new, steps));
            clock::time("oldnew", || remove_covered(&old, &mut new, steps));
            clock::time("newold", || remove_covered(&new, &mut old, steps));
            Ok((old, new))
        };
    let new = clock::time("prune", || layer.prune(depth, ceiling))?.into_groups();
    clock::count(&clock::OLD, last.len() + shorter.len() + same.len());
    let longest = std::sync::atomic::AtomicU64::new(0);
    let start = std::time::Instant::now();
    let add_waiting = |x: (Vec<Label>, &[Label])| {
        let start = std::time::Instant::now();
        let result = add_waiting(x);
        let nanos = start.elapsed().as_nanos() as u64;
        clock::add("cpu", nanos);
        longest.fetch_max(nanos, std::sync::atomic::Ordering::Relaxed);
        result
    };
    let groups: Vec<_> = if small {
        let groups = new.into_iter().zip(waiting.groups());
        groups.map(add_waiting).collect::<Result<_, _>>()?
    } else {
        let groups = new.into_par_iter().zip(waiting.groups());
        groups.map(add_waiting).collect::<Result<_, _>>()?
    };
    clock::add("compare", start.elapsed().as_nanos() as u64);
    clock::add("longest", longest.into_inner());
    drop(waiting);
    let groups: Vec<_> = (groups.iter())
        .map(|(old, new)| (old.as_slice(), new.as_slice()))
        .collect();
    clock::time("join", || SortedLabels::merge(&groups))
}

/// Add empty rows until `rows` has the index `row`.
fn grow<T: Default>(rows: &mut Vec<T>, row: usize) -> Result<(), TryReserveError> {
    rows.try_reserve((row + 1).saturating_sub(rows.len()))?;
    // This loop makes formal verification easier than `resize_with` does.
    while rows.len() <= row {
        rows.push(T::default());
    }
    Ok(())
}

/// The labels that were expanded.
#[derive(Default)]
pub(super) struct Expanded {
    /// The labels of each depth. The row of a finished depth is empty.
    rows: Vec<SortedLabels>,
    /// The depth and the labels of the last call of `add` or `finish`.
    last: (u16, Arc<SortedLabels>),
}

impl Expanded {
    /// Add labels to a depth that a later pass might add more labels to.
    pub fn add(
        &mut self,
        depth: u16,
        sources: SortedLabels,
    ) -> Result<Arc<SortedLabels>, TryReserveError> {
        let sources = Arc::new(sources);
        self.last = (depth, Arc::clone(&sources));
        // `merge` would only copy the row.
        if !sources.is_empty() {
            let row = usize::from(depth);
            grow(&mut self.rows, row)?;
            let old = self.rows[row].groups();
            let groups: Vec<_> = old.into_iter().zip(sources.groups()).collect();
            self.rows[row] = SortedLabels::merge(&groups)?;
        }
        Ok(sources)
    }

    /// Add the last labels of a depth. Only the next depth of this pass is compared with them.
    pub fn finish(&mut self, depth: u16, sources: SortedLabels) -> Arc<SortedLabels> {
        let sources = Arc::new(sources);
        self.last = (depth, Arc::clone(&sources));
        if let Some(row) = self.rows.get_mut(usize::from(depth)) {
            *row = SortedLabels::default();
        }
        sources
    }
}

#[test]
fn a_queued_label_waits_for_its_depth() {
    use super::LabelFields;
    use super::{ActionCombo, Pending};
    use crate::tropical::tests::settings;
    use raphael_sim::{Action, SimulationState};

    let state = SimulationState::new(&settings(&[Action::BasicTouch]).simulator_settings);
    for (steps, action) in [
        (1, ActionCombo::Single(Action::BasicTouch)),
        (2, ActionCombo::StandardTouch),
        (3, ActionCombo::AdvancedTouch),
    ] {
        let mut pending = Pending::new();
        let label = Label::from(LabelFields {
            state,
            duration: 3,
            upper: 0,
            parent: 0,
            action: Some(action),
        });
        pending.push(label).unwrap();
        for step in 1..=steps {
            assert!(pending.waiting());
            // Pruning keeps the depths of empty layers.
            pending.prune(Ceiling::without_table(0)).unwrap();
            assert_eq!(pending.next_depth(), step - 1);
            let QueuedLayer { depth, layer } = pending.advance();
            assert_eq!(depth, step - 1);
            assert_eq!(layer.count(), usize::from(step == steps));
        }
        assert!(!pending.waiting());
    }
}

#[test]
fn groups_give_the_same_sources_as_one_sort() {
    use super::LabelFields;
    use crate::tropical::layer::Layer;
    use crate::tropical::tests::settings;
    use raphael_sim::{Action, SimulationState};

    let start = SimulationState::new(&settings(&[Action::BasicTouch]).simulator_settings);
    let action = super::ActionCombo::Single(Action::BasicTouch);
    let ceiling = Ceiling::without_table(1000);
    let parents = |labels: &[Label]| {
        let mut parents: Vec<u32> = labels.iter().map(|label| label.parent).collect();
        parents.sort_unstable();
        parents
    };
    // `Layer` uses several threads only for the second count.
    for count in [20_000_u32, 100_000] {
        let mut layer = Layer::default();
        let mut expected = Vec::new();
        for i in 0..count {
            let mut state = start;
            state.effects.set_inner_quiet((i % 11) as u8);
            state.effects.set_waste_not((i / 11 % 9) as u8);
            state.progress = (i * 7 % 5) as u16;
            state.quality = (i * 7919 % 997) as u16;
            state.cp = (i.wrapping_mul(104_729) % 101) as u16;
            let label = Label::from(LabelFields {
                state,
                duration: 3,
                upper: (i % 7) as u16,
                parent: i,
                action: Some(action),
            });
            layer.push(label).unwrap();
            if label.upper >= 4 {
                expected.push(label);
            }
        }
        let cut = Cut::new(None, 4, 1000);
        let queued = QueuedLayer { depth: 1, layer };
        let sources = into_sources(
            queued,
            SortedLabels::default(),
            cut,
            ceiling,
            &Expanded::default(),
        )
        .unwrap()
        .0;
        assert!(sources.is_sorted_by_key(Label::key));
        let eligible = expected.len();
        super::prune(&mut expected, ceiling);
        assert!(sources.len() < eligible / 2);
        assert_eq!(parents(&sources), parents(&expected));
    }
}

#[test]
fn small_and_large_layers_lose_the_labels_that_expanded_labels_cover() {
    use super::LabelFields;
    use crate::tropical::layer::Layer;
    use crate::tropical::tests::settings;
    use raphael_sim::{Action, SimulationState};

    let start = SimulationState::new(&settings(&[Action::BasicTouch]).simulator_settings);
    // No two labels have the same key.
    let label = |i: u32| {
        let mut state = start;
        state.effects.set_inner_quiet((i % 11) as u8);
        state.progress = (i / 11) as u16;
        Label::from(LabelFields {
            state,
            duration: 3,
            upper: 0,
            parent: i,
            action: None,
        })
    };
    let ceiling = Ceiling::without_table(1000);
    let cut = Cut::new(None, 0, 1000);
    // `for_each_group` uses several threads only for the second count.
    for count in [20_000_u32, 100_000] {
        let sources = |depth, part: Option<u32>, expanded: &Expanded| {
            let mut layer = Layer::default();
            (0..count)
                .filter(|i| part.is_none_or(|part| i % 4 == part))
                .for_each(|i| layer.push(label(i)).unwrap());
            into_sources(
                QueuedLayer { depth, layer },
                SortedLabels::default(),
                cut,
                ceiling,
                expanded,
            )
            .unwrap()
        };
        let mut expanded = Expanded::default();
        for (depth, part) in [(4, 1), (5, 2), (4, 0)] {
            let row = sources(depth, Some(part), &Expanded::default());
            expanded.add(depth, row).unwrap();
        }
        let left = sources(5, None, &expanded).0;
        assert!(left.is_sorted_by_key(Label::key));
        let mut parents: Vec<u32> = left.iter().map(|label| label.parent).collect();
        parents.sort_unstable();
        assert_eq!(
            parents,
            (0..count).filter(|i| i % 4 == 3).collect::<Vec<_>>()
        );
    }
}

#[test]
fn history_removes_exactly_the_labels_that_an_expanded_label_dominates() {
    use super::LabelFields;
    use crate::tropical::layer::PendingLabel;
    use crate::tropical::tests::settings;
    use rand::{Rng, SeedableRng};
    use raphael_sim::{Action, SimulationState};

    let root = SimulationState::new(&settings(&[Action::BasicTouch]).simulator_settings);
    let mut rng = rand::rngs::StdRng::seed_from_u64(0);
    let mut dropped = 0;
    for (ceiling, losses) in [10, 5]
        .map(|root| Ceiling::from_root(10, Some(root)).unwrap())
        .into_iter()
        .flat_map(|ceiling| [1, 4].map(|losses| (ceiling, losses)))
    {
        let steps = Steps::Same(ceiling);
        let mut expanded = Expanded::default();
        let mut before: Vec<Label> = Vec::new();
        for _ in 0..4 {
            let mut sources: Vec<Label> = (0..200)
                .map(|_| {
                    let mut state = root;
                    state.progress = rng.random_range(0..8);
                    state.cp = rng.random_range(0..6);
                    state.durability = rng.random_range(0..6);
                    state.quality = rng.random_range(0..6);
                    state.unreliable_quality = rng.random_range(0..losses);
                    Label::from(LabelFields {
                        state,
                        duration: rng.random_range(0..6),
                        upper: 0,
                        parent: 0,
                        action: None,
                    })
                })
                .collect();
            sources.sort_by_key(Label::key);
            let fields = |l: &Label| (l.state(), l.duration);
            let expected: Vec<_> = sources
                .iter()
                .filter(|l| {
                    !before
                        .iter()
                        .any(|a| a.key() == l.key() && a.term(steps).covers(l.term(steps)))
                })
                .map(fields)
                .collect();
            let total = sources.len();
            let mut sources = SortedLabels(sources);
            if let Some(row) = expanded.rows.get(3) {
                remove_covered(row.as_slice(), &mut sources.0, steps);
            }
            let sources = expanded.add(3, sources).unwrap();
            let sources = sources.as_slice();
            assert_eq!(sources.iter().map(fields).collect::<Vec<_>>(), expected);
            dropped += total - sources.len();
            before.extend(sources);
            assert_eq!(expanded.rows[3].len(), before.len());
            assert!(expanded.rows[3].0.is_sorted_by_key(Label::key));
        }
        expanded.finish(2, SortedLabels::default());
        assert_eq!(expanded.rows[3].len(), before.len());
        expanded.finish(3, SortedLabels::default());
        assert_eq!(expanded.rows[3].len(), 0);
    }
    assert!(dropped > 0);
}

#[test]
fn an_expanded_label_removes_labels_with_one_step_more() {
    use super::LabelFields;
    use crate::tropical::{layer::Layer, tests::settings};
    use raphael_sim::{Action, SimulationState};

    let state = SimulationState::new(&settings(&[Action::BasicTouch]).simulator_settings);
    let cut = super::expand::Cut::new(None, 0, 1000);
    let sources = |depth, duration, expanded: &Expanded| {
        let mut layer = Layer::default();
        let label = Label::from(LabelFields {
            state,
            duration,
            upper: 100,
            parent: 0,
            action: None,
        });
        layer.push(label).unwrap();
        let queued = QueuedLayer { depth, layer };
        into_sources(
            queued,
            SortedLabels::default(),
            cut,
            Ceiling::without_table(100),
            expanded,
        )
        .unwrap()
    };
    let slow = || sources(3, 9, &Expanded::default());
    // The row and the last labels, only the row, and only the last labels.
    let mut both = Expanded::default();
    both.add(3, slow()).unwrap();
    let mut row = Expanded::default();
    row.add(3, slow()).unwrap();
    row.add(9, SortedLabels::default()).unwrap();
    let mut last = Expanded::default();
    last.finish(3, slow());
    for expanded in [&both, &row, &last] {
        for (depth, left) in [(2, 1), (3, 1), (4, 0), (5, 1)] {
            assert_eq!(sources(depth, 6, expanded).len(), left, "{depth}");
        }
    }
    assert_eq!(sources(3, 9, &row).len(), 0);
}

#[test]
fn waiting_labels_give_the_same_sources_as_new_ones() {
    use super::LabelFields;
    use crate::tropical::layer::Layer;
    use crate::tropical::tests::settings;
    use rand::{Rng, SeedableRng};
    use raphael_sim::{Action, SimulationState};

    let root = SimulationState::new(&settings(&[Action::BasicTouch]).simulator_settings);
    let mut rng = rand::rngs::StdRng::seed_from_u64(0);
    let cut = |floor| Cut::new(None, floor, 1000);
    // `into_sources` uses several threads only for the second count.
    for (count, spread, repeats) in [(200, 2, 100), (30_000, 40, 2)] {
        for (ceiling, _) in [10, 5]
            .map(|upper| Ceiling::from_root(10, Some(upper)).unwrap())
            .into_iter()
            .flat_map(|ceiling| (0..repeats).map(move |i| (ceiling, i)))
        {
            let mut parent = 0;
            let mut labels = || -> Vec<Label> {
                (0..count)
                    .map(|_| {
                        let mut state = root;
                        state.effects.set_inner_quiet(rng.random_range(0..8));
                        state.progress = rng.random_range(0..spread);
                        state.cp = rng.random_range(0..12);
                        state.durability = rng.random_range(0..6);
                        state.quality = rng.random_range(0..12);
                        state.unreliable_quality = rng.random_range(0..3);
                        parent += 1;
                        Label::from(LabelFields {
                            state,
                            duration: rng.random_range(0..6),
                            upper: rng.random_range(0..10),
                            parent,
                            action: None,
                        })
                    })
                    .collect()
            };
            let sources = |labels: &[Label], waiting, floor, expanded: &Expanded| {
                let mut layer = Layer::default();
                for &label in labels {
                    layer.push(label).unwrap();
                }
                let queued = QueuedLayer { depth: 4, layer };
                into_sources(queued, waiting, cut(floor), ceiling, expanded).unwrap()
            };
            let [shorter, first, last, second] = std::array::from_fn(|_| labels());
            let none = SortedLabels::default;
            let mut expanded = Expanded::default();
            expanded
                .add(3, SortedLabels::new(shorter, ceiling))
                .unwrap();
            let mut waiting = sources(&first, none(), 0, &expanded);
            let width = waiting.len() / 3;
            let rest = waiting.split_off_worst(width).unwrap();
            assert_eq!(waiting.len(), width);
            assert!(
                waiting.0.iter().map(Label::rank).min() >= rest.0.iter().map(Label::rank).max()
            );
            expanded.add(4, waiting).unwrap();
            expanded.add(3, SortedLabels::new(last, ceiling)).unwrap();

            let all = [rest.0.as_slice(), &second].concat();
            let expected = sources(&all, none(), 3, &expanded);
            let actual = sources(&second, rest, 3, &expanded);
            assert!(actual.0.is_sorted_by_key(Label::key));
            let states = |labels: &SortedLabels| {
                let mut states: Vec<_> = (labels.0.iter())
                    .map(|label| (label.key(), label.term(Steps::Same(ceiling))))
                    .map(|(key, term)| (key, term.coefficient, term.powers))
                    .collect();
                states.sort_unstable();
                states
            };
            assert!(!expected.is_empty() && expected.len() < all.len());
            assert_eq!(states(&actual), states(&expected));
        }
    }
}
