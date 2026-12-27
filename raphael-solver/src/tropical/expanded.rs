//! The labels that a search has expanded. A label that one of them covers is not needed.
use super::{
    label_list::append,
    layer::{EffectsKey, GROUPS, PendingLabel, PrunedLayer},
    skyline::{Kept, Skyline},
};
use rayon::prelude::*;
use std::collections::TryReserveError;

/// The most expanded labels that a search remembers.
pub(super) const KEPT_LABELS: usize = 10_000_000;

/// Labels sorted by `PendingL::key`. Only `join` and `Expanded` create them.
pub(super) struct SortedLabels<L>(pub(super) Vec<L>);

impl<L> Default for SortedLabels<L> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<L: PendingLabel> SortedLabels<L> {
    /// The key starts with the `EffectsKey`, so the groups are in order.
    pub fn join(layer: PrunedLayer<L>) -> Result<Self, TryReserveError> {
        let groups = layer.into_groups();
        let mut labels = Vec::new();
        labels.try_reserve_exact(groups.iter().map(Vec::len).sum())?;
        for group in groups {
            append(&mut labels, &group)?;
        }
        debug_assert!(labels.is_sorted_by_key(L::key));
        Ok(Self(labels))
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn as_slice(&self) -> &[L] {
        &self.0
    }

    pub fn into_vec(self) -> Vec<L> {
        self.0
    }

    /// Remove the labels that a label of `self` covers. `labels` is sorted by its key.
    pub(super) fn remove_covered<const N: usize>(&self, labels: &mut Vec<L>, context: L::Context)
    where
        L: Skyline<N>,
    {
        debug_assert!(labels.is_sorted_by_key(L::key));
        let mut rest = self.0.as_slice();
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
                    .for_each(|a| kept.push(a.term(context)));
            }
            !kept.covers(label.term(context))
        });
    }
}

/// The labels from the first one whose key is not below `key`. It is usually near the start, so
/// look there first.
fn skip_below<L: PendingLabel>(labels: &[L], key: L::Key) -> &[L] {
    let mut size = 1;
    while size < labels.len() && labels[size - 1].key() < key {
        size *= 2;
    }
    let near = &labels[..size.min(labels.len())];
    &labels[near.partition_point(|a| a.key() < key)..]
}

/// The labels of one depth that were expanded.
pub(super) struct ExpandedLayer<L> {
    pub depth: u16,
    pub labels: SortedLabels<L>,
}

impl<L> Default for ExpandedLayer<L> {
    fn default() -> Self {
        Self {
            depth: 0,
            labels: SortedLabels::default(),
        }
    }
}

/// Remove the labels of `layer` that an expanded label covers.
pub(super) fn remove_expanded<L, const N: usize, const K: usize>(
    layer: &mut PrunedLayer<L>,
    expanded: [(Option<&SortedLabels<L>>, L::Context); K],
) where
    L: PendingLabel + Skyline<N, Context: Sync> + Send + Sync,
{
    layer.for_each_group(|labels| {
        for (old, context) in expanded {
            if let Some(old) = old {
                old.remove_covered(labels, context);
            }
        }
    });
}

/// Add empty rows until `rows` has the index `row`.
pub(super) fn grow<T: Default>(rows: &mut Vec<T>, row: usize) -> Result<(), TryReserveError> {
    rows.try_reserve((row + 1).saturating_sub(rows.len()))?;
    // This loop makes formal verification easier than `resize_with` does.
    while rows.len() <= row {
        rows.push(T::default());
    }
    Ok(())
}

/// Labels already expanded since the last restart, by depth.
/// `LowerBands` owns this history and drops it at a restart.
pub(super) struct Expanded<L> {
    pub(super) rows: Vec<SortedLabels<L>>,
    pub(super) count: usize,
}

impl<L: PendingLabel + Send + Sync> Expanded<L> {
    pub fn new() -> Self {
        Self {
            rows: Vec::new(),
            count: 0,
        }
    }

    pub fn row(&self, depth: u16) -> Option<&SortedLabels<L>> {
        self.rows.get(usize::from(depth))
    }

    pub fn count(&self) -> usize {
        self.count
    }

    /// Labels with different groups of effects are merged on different threads.
    fn merge(
        SortedLabels(old): &SortedLabels<L>,
        SortedLabels(new): &SortedLabels<L>,
    ) -> Result<SortedLabels<L>, TryReserveError> {
        let mut merged = Vec::new();
        merged.try_reserve_exact(old.len() + new.len())?;
        if old.is_empty() {
            merged.extend_from_slice(new);
            return Ok(SortedLabels(merged));
        }
        merged.resize(old.len() + new.len(), old[0]);
        let mut rest = (old.as_slice(), new.as_slice(), merged.as_mut_slice());
        let parts: Vec<_> = (0..GROUPS)
            .map(|group| {
                let end = |v: &[L]| {
                    v.partition_point(|label| EffectsKey::new(label.effects()).group() <= group)
                };
                let (a, old) = rest.0.split_at(end(rest.0));
                let (b, new) = rest.1.split_at(end(rest.1));
                let (out, merged) = std::mem::take(&mut rest.2).split_at_mut(a.len() + b.len());
                rest = (old, new, merged);
                (a, b, out)
            })
            .collect();
        parts.into_par_iter().for_each(|(old, new, out)| {
            let (mut i, mut j) = (0, 0);
            for to in out {
                if j == new.len() || i < old.len() && old[i].key() <= new[j].key() {
                    *to = old[i];
                    i += 1;
                } else {
                    *to = new[j];
                    j += 1;
                }
            }
        });
        Ok(SortedLabels(merged))
    }

    /// Free the rows before `depth`. The rest of the pass reads only this row and deeper ones.
    pub fn free_before(&mut self, depth: u16) {
        for row in self.rows.iter_mut().take(depth.into()) {
            self.count -= std::mem::take(row).len();
        }
    }

    pub fn add(&mut self, depth: u16, sources: &SortedLabels<L>) -> Result<(), TryReserveError> {
        // `merge` would only copy the row.
        if sources.len() == 0 {
            return Ok(());
        }
        let row = usize::from(depth);
        grow(&mut self.rows, row)?;
        self.rows[row] = Self::merge(&self.rows[row], sources)?;
        self.count += sources.len();
        Ok(())
    }
}
