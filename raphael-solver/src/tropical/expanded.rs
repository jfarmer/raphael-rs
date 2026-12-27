//! The labels of each depth that a search has expanded, and those that wait for a later pass.
use super::{
    layer::{EffectsKey, GROUPS, PendingLabel, QueuedLayer, SMALL_LAYER},
    skyline::{Kept, Skyline},
};
use rayon::prelude::*;
use std::{collections::TryReserveError, sync::Arc};

/// Switches of the experiment.
pub(super) static LONGER: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var("LONGER").is_ok());
pub(super) static LIMIT: std::sync::LazyLock<usize> = std::sync::LazyLock::new(|| {
    std::env::var("LIMIT").map_or(usize::MAX, |x| x.parse().unwrap())
});
pub(super) static MOST: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
pub(super) static NANOS: [std::sync::atomic::AtomicUsize; 2] = [const { std::sync::atomic::AtomicUsize::new(0) }; 2];

/// How the number of steps of a label compares with that of a label that it may cover.
#[derive(Clone, Copy)]
pub(super) enum Steps<R> {
    Same(R),
    Fewer,
}

/// Labels sorted by `PendingLabel::key`.
pub(super) struct SortedLabels<L>(Vec<L>);

impl<L> Default for SortedLabels<L> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<L> SortedLabels<L> {
    pub fn len(&self) -> usize {
        self.0.len()
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn as_slice(&self) -> &[L] {
        &self.0
    }
}

impl<L: PendingLabel + Send + Sync> SortedLabels<L> {
    /// Merge the two sorted lists of each group of a `Layer`. The key starts with the
    /// `EffectsKey`, so the groups are in order.
    fn merge(groups: &[(&[L], &[L])]) -> Result<Self, TryReserveError> {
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
        debug_assert!(labels.is_sorted_by_key(L::key));
        Ok(Self(labels))
    }

    /// The labels of each group of a `Layer`.
    fn groups(&self) -> [&[L]; GROUPS] {
        let mut rest = self.0.as_slice();
        std::array::from_fn(|group| {
            let labels;
            (labels, rest) = rest.split_at(rest.partition_point(|a| a.key().0.group() <= group));
            labels
        })
    }

    /// Return the labels for which `now` is true and the others. If there are both, neither list
    /// keeps the memory of `self`, which can be much larger.
    pub fn partition(self, now: impl Fn(&L) -> bool) -> Result<(Self, Self), TryReserveError> {
        let Self(labels) = self;
        let count = labels.iter().filter(|label| now(label)).count();
        if count == labels.len() {
            return Ok((Self(labels), Self::default()));
        }
        if count == 0 {
            return Ok((Self::default(), Self(labels)));
        }
        let (mut first, mut others) = (Vec::new(), Vec::new());
        first.try_reserve_exact(count)?;
        others.try_reserve_exact(labels.len() - count)?;
        for label in labels {
            if now(&label) { &mut first } else { &mut others }.push(label);
        }
        Ok((Self(first), Self(others)))
    }
}

/// The labels from the first one whose key is not below `key`. It is usually near the start, so
/// look there first.
fn skip_below<L: PendingLabel>(labels: &[L], key: (EffectsKey, L::KeyRest)) -> &[L] {
    let mut size = 1;
    while size < labels.len() && labels[size - 1].key() < key {
        size *= 2;
    }
    let near = &labels[..size.min(labels.len())];
    &labels[near.partition_point(|a| a.key() < key)..]
}

/// Remove the labels that a label of `covering` covers. Both are sorted by `PendingLabel::key`.
pub(super) fn remove_covered<L, const N: usize>(
    covering: &[L],
    labels: &mut Vec<L>,
    steps: Steps<L::Rule>,
) where
    L: PendingLabel + Skyline<N, Context = Steps<L::Rule>>,
{
    if covering.is_empty() {
        return;
    }
    debug_assert!(labels.is_sorted_by_key(L::key));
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

/// `old` and `new` are sorted by `PendingLabel::key`, and `merged` has the length of both together.
fn merge_group<L: PendingLabel>((old, new, merged): (&[L], &[L], &mut [L])) {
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

/// Return the labels that `keep` allows and no other label dominates. `waiting` holds the labels of
/// this depth that earlier passes did not expand.
pub(super) fn into_sources<L, const N: usize>(
    queued: QueuedLayer<L>,
    waiting: SortedLabels<L>,
    keep: impl Fn(&L) -> bool + Sync,
    rule: L::Rule,
    expanded: &Expanded<L>,
) -> Result<SortedLabels<L>, TryReserveError>
where
    L: PendingLabel + Skyline<N, Context = Steps<L::Rule>> + Send + Sync,
{
    let QueuedLayer { depth, mut layer } = queued;
    let small = layer.count() + waiting.len() <= SMALL_LAYER;
    layer.retain(&keep);
    let (last_depth, last) = &expanded.last;
    let longer = L::CONTOUR || *LONGER;
    let last = if longer && last_depth + 1 == depth {
        last.as_slice()
    } else {
        &[]
    };
    let row = |depth| (expanded.rows.get(usize::from(depth))).map_or(&[][..], |row| row.as_slice());
    let shorter = depth.checked_sub(1).filter(|_| longer).map_or(&[][..], row);
    let same = row(depth);
    let steps = Steps::Same(rule);
    // An earlier pass compared the waiting labels with each other and with the labels that were
    // expanded before this pass, so only `last` and the new labels can cover them.
    let add_waiting = |(mut new, waiting): (Vec<L>, &[L])| {
        let mut old = Vec::new();
        old.try_reserve_exact(waiting.len())?;
        old.extend(waiting.iter().filter(|label| keep(label)));
        remove_covered(last, &mut old, Steps::Fewer);
        remove_covered(shorter, &mut new, Steps::Fewer);
        remove_covered(same, &mut new, steps);
        remove_covered(&old, &mut new, steps);
        remove_covered(&new, &mut old, steps);
        Ok::<_, TryReserveError>((old, new))
    };
    let new = layer.prune(depth, rule)?.into_groups();
    let groups: Vec<_> = if small {
        let groups = new.into_iter().zip(waiting.groups());
        groups.map(add_waiting).collect::<Result<_, _>>()?
    } else {
        let groups = new.into_par_iter().zip(waiting.groups());
        groups.map(add_waiting).collect::<Result<_, _>>()?
    };
    drop(waiting);
    let groups: Vec<_> = (groups.iter())
        .map(|(old, new)| (old.as_slice(), new.as_slice()))
        .collect();
    SortedLabels::merge(&groups)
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

pub(super) struct Expanded<L> {
    /// The labels of each depth, or an empty row if they were freed.
    pub(super) rows: Vec<Arc<SortedLabels<L>>>,
    /// The depth and the labels of the last call of `add`.
    last: (u16, Arc<SortedLabels<L>>),
}

impl<L> Default for Expanded<L> {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            last: Default::default(),
        }
    }
}

impl<L: PendingLabel + Send + Sync> Expanded<L> {
    pub(super) fn add(
        &mut self,
        depth: u16,
        sources: SortedLabels<L>,
    ) -> Result<Arc<SortedLabels<L>>, TryReserveError> {
        let sources = Arc::new(sources);
        self.last = (depth, Arc::clone(&sources));
        let row = usize::from(depth);
        grow(&mut self.rows, row)?;
        let row = &mut self.rows[row];
        if row.is_empty() {
            *row = Arc::clone(&sources);
        } else if !sources.is_empty() {
            let groups: Vec<_> = row.groups().into_iter().zip(sources.groups()).collect();
            *row = Arc::new(SortedLabels::merge(&groups)?);
        }
        Ok(sources)
    }

    pub(super) fn free_before(&mut self, depth: u16) {
        for row in self.rows.iter_mut().take(depth.into()) {
            *row = Arc::default();
        }
    }
}

pub(super) struct Layers<L> {
    /// The labels of each depth that no pass has expanded yet.
    waiting: Vec<SortedLabels<L>>,
    pub(super) expanded: Expanded<L>,
}

impl<L: PendingLabel + Send + Sync> Layers<L> {
    pub fn new(root: L) -> Self {
        Self {
            waiting: vec![SortedLabels(vec![root])],
            expanded: Expanded::default(),
        }
    }

    pub fn is_finished(&self) -> bool {
        self.waiting.iter().all(SortedLabels::is_empty)
    }

    /// Labels can wait only at depths below this number.
    pub fn depths(&self) -> usize {
        self.waiting.len()
    }

    pub fn waiting(&self) -> impl Iterator<Item = &L> {
        self.waiting.iter().flat_map(SortedLabels::as_slice)
    }

    /// Return the labels of the next depth that this pass expands. `split` returns them and the
    /// labels that wait. Labels for which `keep` is false are removed.
    pub fn advance<const N: usize>(
        &mut self,
        queued: QueuedLayer<L>,
        rule: L::Rule,
        keep: impl Fn(&L) -> bool + Sync,
        split: impl FnOnce(
            SortedLabels<L>,
        ) -> Result<(SortedLabels<L>, SortedLabels<L>), TryReserveError>,
    ) -> Result<Arc<SortedLabels<L>>, TryReserveError>
    where
        L: Skyline<N, Context = Steps<L::Rule>>,
    {
        let depth = queued.depth;
        let row = usize::from(depth);
        grow(&mut self.waiting, row)?;
        let waiting = std::mem::take(&mut self.waiting[row]);
        let begin = std::time::Instant::now();
        let sources = into_sources(queued, waiting, keep, rule, &self.expanded)?;
        NANOS[0].fetch_add(begin.elapsed().as_nanos() as usize, std::sync::atomic::Ordering::Relaxed);
        let (sources, waiting) = split(sources)?;
        self.waiting[row] = waiting;
        // A later pass finds new labels of this depth only if labels of a shorter length wait. Only
        // new labels are compared with the rows before this depth.
        if self.waiting[..row].iter().all(SortedLabels::is_empty) {
            self.expanded.free_before(depth);
        }
        let alone = self.waiting[..row].iter().all(SortedLabels::is_empty);
        let kept: usize = self.expanded.rows.iter().map(|row| row.len()).sum();
        if !L::CONTOUR && (alone && !*LONGER || kept + sources.len() > *LIMIT) {
            if alone {
                self.expanded.free_before(depth + 1);
            }
            return Ok(Arc::new(sources));
        }
        if !L::CONTOUR && !alone {
            MOST.fetch_max(kept + sources.len(), std::sync::atomic::Ordering::Relaxed);
        }
        let begin = std::time::Instant::now();
        let added = self.expanded.add(depth, sources);
        NANOS[1].fetch_add(begin.elapsed().as_nanos() as usize, std::sync::atomic::Ordering::Relaxed);
        added
    }
}

#[cfg(test)]
impl<L: PendingLabel> SortedLabels<L> {
    pub fn from_sorted(labels: Vec<L>) -> Self {
        assert!(labels.is_sorted_by_key(L::key));
        Self(labels)
    }
}

#[cfg(test)]
impl<L> Layers<L> {
    /// Let several labels wait at depth 0.
    pub fn with_waiting(labels: SortedLabels<L>) -> Self {
        Self {
            waiting: vec![labels],
            expanded: Expanded::default(),
        }
    }
}
