//! The choice of the labels that a pass of Contour expands.
use super::Label;
use crate::tropical::{expanded::SortedLabels, layer::PendingLabel};
use std::{cmp::Reverse, collections::TryReserveError, num::NonZeroUsize};

/// Return the `width` best labels and the others. Neither keeps the memory of `labels`, which is
/// often much larger than the best labels. The choice does not depend on the order of labels
/// with the same key.
pub(super) fn split(
    sorted: SortedLabels<Label>,
    width: NonZeroUsize,
) -> Result<(SortedLabels<Label>, SortedLabels<Label>), TryReserveError> {
    let labels = sorted.as_slice();
    let width = width.get();
    if labels.len() <= width {
        return Ok((sorted, SortedLabels::default()));
    }
    let mut ranks = Vec::new();
    ranks.try_reserve_exact(labels.len())?;
    ranks.extend(labels.iter().map(Label::rank));
    let (better, &mut rank, _) = ranks.select_nth_unstable_by_key(width - 1, |&x| Reverse(x));
    let better = better.iter().filter(|&&x| x > rank).count();
    // No two labels have the same rank, key and durability, because one of them would cover
    // the other.
    let tie = |label: &Label| (label.key(), label.durability);
    let mut ties = Vec::new();
    ties.try_reserve_exact(ranks.iter().filter(|&&x| x == rank).count())?;
    ties.extend(labels.iter().filter(|x| x.rank() == rank).map(tie));
    let (_, &mut last, _) = ties.select_nth_unstable(width - better - 1);
    let (best, others) = sorted
        .partition(|label| label.rank() > rank || (label.rank() == rank && tie(label) <= last))?;
    debug_assert_eq!(best.len(), width);
    Ok((best, others))
}

#[cfg(test)]
use super::{Steps, expand::Cut, quality_bound::Ceiling};
#[cfg(test)]
use crate::tropical::{
    expanded::{Expanded, Layers, into_sources, remove_covered},
    layer::{QueuedLayer, SMALL_LAYER},
    skyline::Skyline,
};

/// Sort `labels` and remove the dominated ones.
#[cfg(test)]
pub(super) fn sorted(mut labels: Vec<Label>, ceiling: Ceiling) -> SortedLabels<Label> {
    super::prune(&mut labels, ceiling);
    SortedLabels::from_sorted(labels)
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
            |label| cut.eligible(label.upper, 1),
            ceiling,
            &Expanded::default(),
        )
        .unwrap();
        let sources = sources.as_slice();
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
    // `into_sources` uses several threads only for the second count.
    for count in [20_000_u32, 100_000] {
        let sources = |depth, part: Option<u32>, expanded: &Expanded<Label>| {
            let mut layer = Layer::default();
            (0..count)
                .filter(|i| part.is_none_or(|part| i % 4 == part))
                .for_each(|i| layer.push(label(i)).unwrap());
            into_sources(
                QueuedLayer { depth, layer },
                SortedLabels::default(),
                |label| cut.eligible(label.upper, depth),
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
        let left = sources(5, None, &expanded);
        let left = left.as_slice();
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
            if let Some(row) = expanded.rows.get(3) {
                remove_covered(row.as_slice(), &mut sources, steps);
            }
            let sources = expanded.add(3, SortedLabels::from_sorted(sources)).unwrap();
            let sources = sources.as_slice();
            assert_eq!(sources.iter().map(fields).collect::<Vec<_>>(), expected);
            dropped += total - sources.len();
            before.extend(sources);
            assert_eq!(expanded.rows[3].len(), before.len());
            assert!(expanded.rows[3].as_slice().is_sorted_by_key(Label::key));
        }
        expanded.free_before(3);
        assert_eq!(expanded.rows[3].len(), before.len());
        expanded.free_before(4);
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
    let sources = |depth, duration, expanded: &Expanded<Label>| {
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
            |label| cut.eligible(label.upper, depth),
            Ceiling::without_table(100),
            expanded,
        )
        .unwrap()
    };
    let slow = || sources(3, 9, &Expanded::default());
    let mut last = Expanded::default();
    last.add(3, slow()).unwrap();
    let mut row = Expanded::default();
    row.add(3, slow()).unwrap();
    row.add(9, SortedLabels::default()).unwrap();
    for expanded in [&last, &row] {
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
    for (count, spread, repeats) in [(200, 2, 100), (40_000, 40, 2)] {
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
            let sources = |labels: &[Label], waiting, floor, expanded: &Expanded<Label>| {
                let mut layer = Layer::default();
                for &label in labels {
                    layer.push(label).unwrap();
                }
                let queued = QueuedLayer { depth: 4, layer };
                let keep = |label: &Label| cut(floor).eligible(label.upper, 4);
                into_sources(queued, waiting, keep, ceiling, expanded).unwrap()
            };
            let [shorter, first, last, second] = std::array::from_fn(|_| labels());
            let none = SortedLabels::default;
            let mut expanded = Expanded::default();
            expanded.add(3, sorted(shorter, ceiling)).unwrap();
            let left = sources(&first, none(), 0, &expanded);
            let width = NonZeroUsize::new(left.len() / 3).unwrap();
            let (waiting, rest) = split(left, width).unwrap();
            assert_eq!(waiting.len(), width.get());
            assert_eq!(rest.len() + count > SMALL_LAYER, count > 200);
            assert!(
                waiting.as_slice().iter().map(Label::rank).min()
                    >= rest.as_slice().iter().map(Label::rank).max()
            );
            expanded.add(4, waiting).unwrap();
            expanded.add(3, sorted(last, ceiling)).unwrap();

            let all = [rest.as_slice(), &second].concat();
            let expected = sources(&all, none(), 3, &expanded);
            let actual = sources(&second, rest, 3, &expanded);
            assert!(actual.as_slice().is_sorted_by_key(Label::key));
            let states = |labels: &SortedLabels<Label>| {
                let mut states: Vec<_> = (labels.as_slice().iter())
                    .map(|label| (label.key(), label.term(Steps::Same(ceiling))))
                    .map(|(key, term)| (key, term.coefficient, term.powers))
                    .collect();
                states.sort_unstable();
                states
            };
            assert!(expected.len() > 0 && expected.len() < all.len());
            assert_eq!(states(&actual), states(&expected));
        }
    }
}

#[test]
fn the_choice_of_the_best_labels_ignores_the_order_of_labels_with_one_key() {
    use super::LabelFields;
    use crate::tropical::tests::settings;
    use rand::{Rng, SeedableRng};
    use raphael_sim::{Action, SimulationState};

    let root = SimulationState::new(&settings(&[Action::BasicTouch]).simulator_settings);
    let mut rng = rand::rngs::StdRng::seed_from_u64(0);
    let labels: Vec<_> = (0..2000)
        .map(|parent| {
            let mut state = root;
            state.progress = rng.random_range(0..20);
            state.cp = rng.random_range(0..3);
            state.durability = rng.random_range(0..6);
            state.quality = rng.random_range(0..3);
            Label::from(LabelFields {
                state,
                duration: 0,
                upper: 5,
                parent,
                action: None,
            })
        })
        .collect();
    let sorted = sorted(labels, Ceiling::without_table(10))
        .as_slice()
        .to_vec();
    let mut reversed: Vec<_> = sorted.iter().rev().copied().collect();
    reversed.sort_by_key(Label::key);
    let mut tied = 0;
    for width in (1..sorted.len()).filter_map(NonZeroUsize::new) {
        let split = |labels: &[Label]| {
            let labels = SortedLabels::from_sorted(labels.to_vec());
            let (best, others) = split(labels, width).unwrap();
            [best, others].map(|labels| {
                let labels = labels.as_slice();
                assert!(labels.is_sorted_by_key(Label::key));
                let mut ranks: Vec<_> = labels.iter().map(|x| (x.rank(), x.parent)).collect();
                ranks.sort_unstable();
                ranks
            })
        };
        let [best, others] = split(&sorted);
        assert_eq!(best.len(), width.get());
        let (lowest, highest) = (best[0].0, others.last().unwrap().0);
        assert!(lowest >= highest);
        tied += usize::from(lowest == highest);
        assert_eq!([best, others], split(&reversed));
    }
    assert!(tied > 10, "{tied}");
}

#[test]
fn new_labels_are_compared_with_all_expanded_labels_one_step_shorter() {
    use super::LabelFields;
    use crate::tropical::layer::Layer;
    use crate::tropical::tests::settings;
    use raphael_sim::{Action, SimulationState};

    let root = SimulationState::new(&settings(&[Action::BasicTouch]).simulator_settings);
    let label = |cp, quality| {
        Label::from(LabelFields {
            state: SimulationState {
                cp,
                quality,
                ..root
            },
            duration: 0,
            upper: 100,
            parent: 0,
            action: None,
        })
    };
    let ceiling = Ceiling::without_table(100);
    let mut layers = Layers::with_waiting(sorted(vec![label(1, 9), label(5, 1)], ceiling));
    let mut advance = |depth, labels: &[Label], width| {
        let mut layer = Layer::default();
        for &label in labels {
            layer.push(label).unwrap();
        }
        let width = NonZeroUsize::new(width).unwrap();
        let sources = layers
            .advance(
                QueuedLayer { depth, layer },
                ceiling,
                |_| true,
                |labels| split(labels, width),
            )
            .unwrap();
        let labels: Vec<_> = (sources.as_slice().iter())
            .map(|x| (x.cp, x.quality))
            .collect();
        let kept: Vec<_> = (layers.expanded.rows.iter()).map(|row| row.len()).collect();
        (labels, kept)
    };
    assert_eq!(advance(0, &[], 1), (vec![(1, 9)], vec![1]));
    assert_eq!(advance(0, &[], 2), (vec![(5, 1)], vec![2]));
    // The first pass expanded a label that covers the first of these labels.
    let new = [label(1, 8), label(2, 2)];
    assert_eq!(advance(1, &new, 2), (vec![(2, 2)], vec![0, 1]));
}
