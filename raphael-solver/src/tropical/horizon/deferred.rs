use super::{Label, Pending};
use crate::tropical::layer::{PrunedLayer, SetAside};
use std::collections::TryReserveError;

/// The labels of one length that need more slow steps than the search allows so far, by depth.
/// The search raises its limit when no macro is within it, and then expands them, so no label is
/// expanded twice.
#[derive(Default)]
pub(super) struct Deferred {
    layers: SetAside<Label>,
}

impl Deferred {
    /// Take the next layer of `pending`, and add the labels that were set aside at its depth. Set
    /// aside the labels that need more than `most_slow` slow steps.
    pub fn advance(
        &mut self,
        most_slow: u8,
        pending: &mut Pending<Label>,
    ) -> Result<PrunedLayer<Label>, TryReserveError> {
        self.layers
            .prune_and_split(pending.advance(), (), |label| label.least_slow > most_slow)
    }

    /// The least limit that admits another label, unless every label is slower than `best`. A label
    /// that is as fast as `best` can still lead to more quality.
    pub fn next_limit(&self, best: Option<Label>) -> Option<u8> {
        let least = self.layers.iter().map(|label| label.least_slow).min();
        least.filter(|&least| best.is_none_or(|best| least <= best.least_slow))
    }
}

#[cfg(test)]
mod tests;
