//! The labels of one depth that wait for expansion. Both searches sort a layer to remove
//! the dominated labels. `Layer` splits it into groups, so that only a part is sorted at a time.
use std::{collections::TryReserveError, hash::Hash, ops::Range, sync::Mutex};

use raphael_sim::{Effects, SimulationState};
use rayon::prelude::*;
use rustc_hash::FxHashMap;

use crate::actions::ActionCombo;
use dp_tables::label_list::LabelList;

pub(super) const GROUPS: usize = 16;
const _: () = assert!(GROUPS.is_power_of_two());

/// Pruning a group creates an index of its labels, so this limits the extra memory. The groups can
/// have different sizes, above all in Horizon.
const GROUPS_AT_ONCE: usize = 4;

/// The threads that work on the groups of a layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Threads {
    One,
    All,
}

impl Threads {
    /// Giving the groups of a small layer to other threads would take longer than the work. The
    /// groups of a larger layer have on average at least 128 labels, as many as a task of
    /// `Expansion` has.
    pub fn for_labels(count: usize) -> Self {
        if count <= GROUPS * 128 {
            Self::One
        } else {
            Self::All
        }
    }
}

/// Fewer waiting labels than this are not pruned before their layer is taken.
const LARGE_PENDING_LABELS: usize = if cfg!(test) { 8 } else { 4_000_000 };

pub(super) trait PendingLabel: Copy {
    fn state(&self) -> SimulationState;

    fn effects(&self) -> Effects {
        self.state().effects
    }

    /// Labels for which this is equal are in the same group of a `Layer`. It must be equal for labels
    /// that `prune` compares.
    fn group_effects(&self) -> Effects {
        self.effects()
    }

    /// The action that led to this label, or `None` for the initial state.
    fn action(&self) -> Option<ActionCombo>;

    /// What `prune` needs besides the labels.
    type Rule: Copy + Sync;

    /// The most bytes that `prune` allocates for each label.
    const INDEX_BYTES: usize;

    /// Return the indices of the labels that are not dominated, in sorted order. A label may be
    /// compared only with labels that have the same `group_effects`.
    fn prune(labels: SameDepth<'_, Self>, rule: Self::Rule) -> Result<Vec<u32>, TryReserveError>;
}

/// Labels of one depth. Only this module creates one, so `PendingLabel::prune` can compare the
/// labels without their depth.
pub(super) struct SameDepth<'a, L>(&'a LabelList<L>);

impl<'a, L> SameDepth<'a, L> {
    pub fn labels(self) -> &'a LabelList<L> {
        self.0
    }
}

/// Call `f` with the item of each group.
pub(super) fn for_each_group<T>(
    mut groups: impl Iterator<Item = T> + Send,
    threads: Threads,
    f: impl Fn(T) -> Result<(), TryReserveError> + Sync,
) -> Result<(), TryReserveError> {
    match threads {
        Threads::One => groups.try_for_each(f),
        Threads::All => {
            // Each task takes the next group when it finishes one, because the groups can have
            // different sizes.
            let groups = Mutex::new(groups);
            let next = || groups.lock().unwrap().next();
            (0..GROUPS_AT_ONCE)
                .into_par_iter()
                .try_for_each(|_| std::iter::from_fn(next).try_for_each(&f))
        }
    }
}

/// The most labels that `for_each_group` can work on at the same time.
pub(super) fn most_at_once(mut counts: [usize; GROUPS]) -> usize {
    counts.sort_unstable();
    counts[GROUPS - GROUPS_AT_ONCE..].iter().sum()
}

const KEY_FACTOR: u64 = 0x9e37_79b9_7f4a_7c15;
const _: () = assert!(KEY_FACTOR % 2 == 1);

/// Different effects have different keys, because the factor is odd. The high bits depend on
/// all effects.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct EffectsKey(u64);

impl EffectsKey {
    pub fn new(effects: Effects) -> Self {
        Self(effects.into_bits().wrapping_mul(KEY_FACTOR))
    }

    /// The highest bits of the key.
    pub fn group(self) -> usize {
        (self.0 >> (u64::BITS - GROUPS.ilog2())) as usize
    }
}

/// The entries of labels, and the part of them for each of the effects.
pub(super) type ByEffects<E, K> = (Vec<E>, Vec<(K, Range<usize>)>);

/// Create an entry from each label and its index. Group the entries by the effects of the labels,
/// in the order of `key`, which must differ for different effects.
///
/// The number of different effects is much lower than the number of labels, so a hash table groups
/// the labels faster than a sort does.
pub(super) fn group_by_effects<L: PendingLabel, E: Copy + Default, K: Copy + Ord + Hash>(
    labels: &LabelList<L>,
    key: impl Fn(Effects) -> K,
    entry: impl Fn(&L, u32) -> E,
) -> Result<ByEffects<E, K>, TryReserveError> {
    let mut found: FxHashMap<K, u32> = FxHashMap::default();
    let mut counts: Vec<(K, usize)> = Vec::new();
    let mut class_of: Vec<u32> = Vec::new();
    class_of.try_reserve_exact(labels.count())?;
    for label in labels.chunks().flatten() {
        let key = key(label.effects());
        let class = *found.entry(key).or_insert_with(|| {
            counts.push((key, 0));
            counts.len() as u32 - 1
        });
        counts[class as usize].1 += 1;
        class_of.push(class);
    }
    let mut classes: Vec<usize> = (0..counts.len()).collect();
    classes.sort_unstable_by_key(|&class| counts[class].0);
    let mut next = vec![0; counts.len()];
    let mut effects = Vec::with_capacity(counts.len());
    let mut start = 0;
    for class in classes {
        let (key, count) = counts[class];
        let end = start + count;
        next[class] = start;
        effects.push((key, start..end));
        start = end;
    }
    let mut entries = Vec::new();
    entries.try_reserve_exact(labels.count())?;
    entries.resize(labels.count(), E::default());
    for ((i, label), class) in (0..).zip(labels.chunks().flatten()).zip(class_of) {
        let next = &mut next[class as usize];
        entries[*next] = entry(label, i);
        *next += 1;
    }
    Ok((entries, effects))
}

/// The labels of one depth. Other modules add labels only through `Pending::push`, so that a layer
/// does not mix depths.
///
/// Labels with the same effects are in the same group. If each group is sorted by
/// `EffectsKey`, the groups joined in order are sorted too.
pub(super) struct Layer<L> {
    groups: [LabelList<L>; GROUPS],
}

impl<L> Default for Layer<L> {
    fn default() -> Self {
        Self {
            groups: Default::default(),
        }
    }
}

/// A layer that `Pending::advance` returned, and its depth. Keeping them together makes formal
/// verification easier, because the depth must be the one of this layer.
pub(super) struct QueuedLayer<L> {
    depth: u16,
    layer: Layer<L>,
}

impl<L> QueuedLayer<L> {
    pub fn depth(&self) -> u16 {
        self.depth
    }

    pub fn into_depth_and_layer(self) -> (u16, Layer<L>) {
        (self.depth, self.layer)
    }
}

/// A layer in which each group is sorted and has no dominated labels. A new label could break
/// both, so labels cannot be added.
pub(super) struct PrunedLayer<L> {
    /// The parts of each group.
    groups: [Vec<Vec<L>>; GROUPS],
}

impl<L: PendingLabel + Send> Layer<L> {
    fn push(&mut self, label: L) -> Result<(), TryReserveError> {
        self.groups[EffectsKey::new(label.group_effects()).group()].push(label)
    }

    // The closure makes formal verification easier than a method path does.
    #[expect(clippy::redundant_closure_for_method_calls)]
    pub fn count(&self) -> usize {
        self.groups.iter().map(|group| group.count()).sum()
    }

    fn group_counts(&self) -> [usize; GROUPS] {
        self.groups.each_ref().map(LabelList::count)
    }

    fn bytes(&self) -> usize {
        self.groups.iter().map(LabelList::bytes).sum()
    }

    pub fn retain(&mut self, keep: impl Fn(&L) -> bool + Sync) {
        let threads = Threads::for_labels(self.count());
        let retain = |group: &mut LabelList<L>| group.retain(&keep);
        match threads {
            Threads::One => self.groups.iter_mut().for_each(retain),
            Threads::All => self.groups.par_iter_mut().for_each(retain),
        }
    }

    /// The most bytes that the indices of the groups that are pruned at the same time can take.
    fn index_bytes(&self) -> usize {
        most_at_once(self.group_counts()).saturating_mul(L::INDEX_BYTES)
    }

    /// Split each group into parts of at most `part` labels.
    pub fn prune(mut self, rule: L::Rule, part: usize) -> Result<PrunedLayer<L>, TryReserveError> {
        let threads = Threads::for_labels(self.count());
        let groups = self.map_groups([(); GROUPS], threads, |group, ()| {
            let group = std::mem::take(group);
            let kept = L::prune(SameDepth(&group), rule)?;
            let copy = |indices: &[u32]| {
                let mut labels = Vec::new();
                labels.try_reserve_exact(indices.len())?;
                labels.extend(indices.iter().map(|&i| *group.get(i as usize)));
                Ok(labels)
            };
            kept.chunks(part).map(copy).collect()
        })?;
        Ok(PrunedLayer { groups })
    }

    /// Remove the dominated labels without copying the others.
    fn prune_in_place(&mut self, rule: L::Rule) -> Result<(), TryReserveError> {
        let threads = Threads::for_labels(self.count());
        self.map_groups([(); GROUPS], threads, |group, ()| {
            let indices = L::prune(SameDepth(group), rule)?;
            let mut kept = Vec::new();
            kept.try_reserve_exact(group.count())?;
            kept.resize(group.count(), false);
            for i in indices {
                kept[i as usize] = true;
            }
            let mut kept = kept.into_iter();
            group.retain(|_| kept.next() == Some(true));
            Ok(())
        })?;
        Ok(())
    }

    /// Call `map` with each group and its item of `with`.
    pub fn map_groups<T: Send, R: Default + Send>(
        &mut self,
        with: [T; GROUPS],
        threads: Threads,
        map: impl Fn(&mut LabelList<L>, T) -> Result<R, TryReserveError> + Sync,
    ) -> Result<[R; GROUPS], TryReserveError> {
        let mut results: [R; GROUPS] = Default::default();
        let groups = self.groups.iter_mut().zip(with).zip(&mut results);
        for_each_group(groups, threads, |((group, with), result)| {
            *result = map(group, with)?;
            Ok(())
        })?;
        Ok(results)
    }
}

impl<L> PrunedLayer<L> {
    pub fn into_groups(self) -> [Vec<Vec<L>>; GROUPS] {
        self.groups
    }
}

/// The layers that wait for expansion. An action takes one to three steps. So after
/// `advance` returns the layer of depth d, these are the layers of depths d+1, d+2 and d+3.
pub(super) struct Pending<L> {
    /// The depth of `layers[0]`. Each of the others is one deeper than the one before it.
    /// Storing one depth makes formal verification easier than a depth in each layer does,
    /// because nothing has to prove that the three depths stay consecutive.
    next_depth: u16,
    layers: [Layer<L>; 3],
    /// The labels are pruned when there are more than this.
    limit: usize,
}

impl<L: PendingLabel + Send> Pending<L> {
    pub fn new() -> Self {
        Self {
            next_depth: 0,
            layers: Default::default(),
            limit: LARGE_PENDING_LABELS,
        }
    }

    /// `label` must be the initial label, or a child of a label that has the depth of the layer that
    /// `advance` returned last. The next `advance` returns a label without an action.
    pub fn push(&mut self, label: L) -> Result<(), TryReserveError> {
        let steps = label.action().map_or(1, ActionCombo::steps);
        self.layers[usize::from(steps) - 1].push(label)
    }

    // The closure makes formal verification easier than a method path does.
    #[expect(clippy::redundant_closure_for_method_calls)]
    fn count(&self) -> usize {
        self.layers.iter().map(|layer| layer.count()).sum()
    }

    pub fn bytes(&self) -> usize {
        self.layers.iter().map(Layer::bytes).sum()
    }

    /// The most bytes that `prune` allocates.
    pub fn index_bytes(&self) -> usize {
        self.layers
            .iter()
            .map(Layer::index_bytes)
            .max()
            .unwrap_or(0)
    }

    /// The sizes of the groups of the layer that `advance` returns next.
    pub fn next_counts(&self) -> [usize; GROUPS] {
        self.layers[0].group_counts()
    }

    pub fn waiting(&self) -> bool {
        self.count() > 0
    }

    /// The depth of the layer that `advance` returns next.
    pub fn next_depth(&self) -> u16 {
        self.next_depth
    }

    pub fn advance(&mut self) -> QueuedLayer<L> {
        let depth = self.next_depth;
        let layer = std::mem::take(&mut self.layers[0]);
        self.layers.rotate_left(1);
        self.next_depth = depth + 1;
        QueuedLayer { depth, layer }
    }

    pub fn exceeds_limit(&self) -> bool {
        self.count() > self.limit
    }

    pub fn retain(&mut self, keep: impl Fn(&L) -> bool + Sync) {
        for layer in &mut self.layers {
            layer.retain(&keep);
        }
    }

    /// The new limit is twice the number of labels that are left, so the total cost of pruning
    /// is in proportion to the number of labels that are added.
    pub fn prune(&mut self, rule: L::Rule) -> Result<(), TryReserveError> {
        for layer in &mut self.layers {
            layer.prune_in_place(rule)?;
        }
        self.limit = LARGE_PENDING_LABELS.max(2 * self.count());
        Ok(())
    }
}

#[cfg(test)]
impl<L: PendingLabel + Send> QueuedLayer<L> {
    pub fn new(depth: u16, labels: impl IntoIterator<Item = L>) -> Self {
        let mut layer = Layer::default();
        for label in labels {
            layer.push(label).unwrap();
        }
        Self { depth, layer }
    }
}

/// The labels that `PendingLabel::prune` keeps if all `labels` have the same depth.
#[cfg(test)]
pub(super) fn pruned<L: PendingLabel>(labels: Vec<L>, rule: L::Rule) -> Vec<L> {
    let mut list = LabelList::default();
    labels.iter().for_each(|&label| list.push(label).unwrap());
    let kept = L::prune(SameDepth(&list), rule).unwrap();
    kept.iter().map(|&i| labels[i as usize]).collect()
}
