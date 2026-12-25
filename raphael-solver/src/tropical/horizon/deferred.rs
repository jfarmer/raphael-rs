use super::{Label, Pending};
use crate::tropical::layer::Layer;
use std::collections::{BTreeMap, TryReserveError};

/// `Deferred::prune` does nothing below this number of labels.
const LARGE: usize = if cfg!(test) { 8 } else { 1 << 20 };

/// The labels of one length that need more slow steps than the search allows so far. The search
/// raises its limit when no macro is within it, and then expands them, so no label is expanded
/// twice.
pub(super) struct Deferred {
    /// The keys are the depth and `Label::least_slow`.
    layers: BTreeMap<(u16, u8), Layer<Label>>,
    /// The best finished macro among them.
    finished: Option<Label>,
    count: usize,
    /// The labels are pruned when there are more than this.
    limit: usize,
}

impl Deferred {
    pub fn new() -> Self {
        Self {
            layers: BTreeMap::new(),
            finished: None,
            count: 0,
            limit: LARGE,
        }
    }

    pub fn finish(&mut self, label: Label) {
        if self.finished.is_none_or(|best| label.faster_than(&best)) {
            self.finished = Some(label);
        }
    }

    /// `depth` is the number of steps up to `label`.
    pub fn push(&mut self, depth: u16, label: Label) -> Result<(), TryReserveError> {
        if !self.too_slow(label.least_slow) {
            self.layers
                .entry((depth, label.least_slow))
                .or_default()
                .push(label)?;
            self.count += 1;
        }
        Ok(())
    }

    /// Whether a macro with `least_slow` slow steps is slower than `finished`.
    fn too_slow(&self, least_slow: u8) -> bool {
        self.finished
            .is_some_and(|best| least_slow > best.least_slow)
    }

    /// Move the labels that need at most `most_slow` slow steps to the next layer of `pending`.
    pub fn admit(
        &mut self,
        most_slow: u8,
        pending: &mut Pending<Label>,
    ) -> Result<(), TryReserveError> {
        let depth = pending.next_depth();
        for least_slow in 0..=most_slow {
            let Some(layer) = self.layers.remove(&(depth, least_slow)) else {
                continue;
            };
            self.count -= layer.count();
            for label in layer.prune(depth, ())?.into_groups().into_iter().flatten() {
                pending.push_next(label)?;
            }
        }
        Ok(())
    }

    /// Free the dominated labels, and those that can only finish later than `finished`.
    pub fn prune(&mut self) -> Result<(), TryReserveError> {
        if self.count <= self.limit {
            return Ok(());
        }
        self.count = 0;
        for ((depth, least_slow), layer) in std::mem::take(&mut self.layers) {
            if !self.too_slow(least_slow) {
                let layer = layer.prune(depth, ())?.reopen();
                self.count += layer.count();
                self.layers.insert((depth, least_slow), layer);
            }
        }
        self.limit = LARGE.max(2 * self.count);
        Ok(())
    }

    /// The least limit that admits another label or `finished`.
    pub fn next_limit(&self) -> Option<u8> {
        let labels = self.layers.keys().map(|&(_, least_slow)| least_slow);
        labels.chain(self.finished.map(|x| x.least_slow)).min()
    }

    /// The best finished macro with at most `most_slow` slow steps. Another label can still
    /// finish at the same time with more quality.
    pub fn finished(&self, most_slow: u8) -> Option<Label> {
        self.finished.filter(|x| x.least_slow <= most_slow)
    }
}

#[cfg(test)]
mod tests;
