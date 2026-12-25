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
    /// The labels are pruned when there are more than this.
    limit: usize,
}

impl Deferred {
    pub fn new() -> Self {
        Self {
            layers: BTreeMap::new(),
            limit: LARGE,
        }
    }

    /// `depth` is the number of steps up to `label`.
    pub fn push(&mut self, depth: u16, label: Label) -> Result<(), TryReserveError> {
        let layer = self.layers.entry((depth, label.least_slow)).or_default();
        layer.push(label)
    }

    /// Move the labels that need at most `most_slow` slow steps to the next layer of `pending`.
    pub fn admit(
        &mut self,
        most_slow: u8,
        pending: &mut Pending<Label>,
    ) -> Result<(), TryReserveError> {
        let depth = pending.next_depth();
        for least_slow in 0..=most_slow {
            if let Some(layer) = self.layers.remove(&(depth, least_slow)) {
                pending.append_next(layer)?;
            }
        }
        Ok(())
    }

    /// Free the dominated labels, and those that can only finish later than `best`.
    pub fn prune(&mut self, best: Option<Label>) -> Result<(), TryReserveError> {
        if self.count() <= self.limit {
            return Ok(());
        }
        self.layers
            .retain(|&(_, least_slow), _| best.is_none_or(|best| least_slow <= best.least_slow));
        for (&(depth, _), layer) in &mut self.layers {
            *layer = std::mem::take(layer).prune(depth, ())?.reopen();
        }
        self.limit = LARGE.max(2 * self.count());
        Ok(())
    }

    fn count(&self) -> usize {
        self.layers.values().map(Layer::count).sum()
    }

    /// The least limit that admits another label.
    pub fn least_slow(&self) -> Option<u8> {
        self.layers.keys().map(|&(_, least_slow)| least_slow).min()
    }
}

#[cfg(test)]
mod tests;
