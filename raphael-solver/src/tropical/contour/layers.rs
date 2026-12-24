//! A grouped action consumes one to three lines. After we take depth d,
//! these vectors hold exactly the destinations d+1, d+2 and d+3.
use super::{Label, expand::Cut, quality_bound::Ceiling};

pub(super) struct Pending {
    now: Vec<Label>,
    next: Vec<Label>,
    last: Vec<Label>,
}

impl Pending {
    pub fn new() -> Self {
        Self {
            now: Vec::new(),
            next: Vec::new(),
            last: Vec::new(),
        }
    }

    pub fn seed(&mut self, root: Label) {
        self.now.push(root);
    }

    pub fn waiting(&self) -> bool {
        !self.now.is_empty() || !self.next.is_empty() || !self.last.is_empty()
    }

    pub fn count(&self) -> usize {
        self.now.len() + self.next.len() + self.last.len()
    }

    pub fn advance(self) -> (Vec<Label>, Self) {
        (
            self.now,
            Self {
                now: self.next,
                next: self.last,
                last: Vec::new(),
            },
        )
    }

    pub fn queue(&mut self, steps: u8, label: Label) {
        match steps {
            1 => self.now.push(label),
            2 => self.next.push(label),
            _ => self.last.push(label),
        }
    }
}

// A crossing is stored at its absolute depth. A resumed pass moves
// each depth into the active layer before filtering the combined vector.
pub(super) struct LabelsByDepth {
    rows: Vec<Vec<Label>>,
}

impl LabelsByDepth {
    pub fn new() -> Self {
        Self { rows: Vec::new() }
    }

    pub fn pending(&self, lines: u16) -> bool {
        usize::from(lines) < self.rows.len()
    }

    pub fn count(&self) -> usize {
        let mut count = 0;
        for row in &self.rows {
            count += row.len();
        }
        count
    }

    pub fn save(&mut self, lines: u16, label: Label) {
        let depth = usize::from(lines);
        while self.rows.len() <= depth {
            self.rows.push(Vec::new());
        }
        self.rows[depth].push(label);
    }

    pub fn drain(&mut self, lines: u16, layer: &mut Vec<Label>) {
        if self.pending(lines) {
            layer.append(&mut std::mem::take(&mut self.rows[usize::from(lines)]));
        }
    }
}

/// Labels already expanded since the last restart, by depth. Each row is sorted by `Label::key`.
/// `LowerBands` owns this history and drops it at a restart.
pub(super) struct Expanded {
    rows: Vec<Vec<Label>>,
    count: usize,
}

impl Expanded {
    pub fn new() -> Self {
        Self {
            rows: Vec::new(),
            count: 0,
        }
    }

    pub fn count(&self) -> usize {
        self.count
    }

    // Find the next run in a sorted row. Regardless of the order,
    // only an actual same-key witness can cause a deletion.
    fn first(old: &[Label], mut start: usize, target: Label) -> usize {
        let mut end = old.len();
        if start < end && old[start].key() < target.key() {
            while start < end {
                let mid = start + (end - start) / 2;
                if old[mid].key() < target.key() {
                    start = mid + 1;
                } else {
                    end = mid;
                }
            }
        }
        start
    }

    fn covered(old: &[Label], mut i: usize, label: Label, ceiling: Ceiling) -> bool {
        while i < old.len() && old[i].key() == label.key() {
            if old[i].dominates(label, ceiling) {
                return true;
            }
            i += 1;
        }
        false
    }

    fn filter(old: &[Label], sources: &mut Vec<Label>, ceiling: Ceiling) {
        let mut start = 0;
        let mut used = 0;
        let mut i = 0;
        while i < sources.len() {
            let label = sources[i];
            start = Self::first(old, start, label);
            if !Self::covered(old, start, label, ceiling) {
                sources[used] = label;
                used += 1;
            }
            i += 1;
        }
        sources.truncate(used);
    }

    fn merge(old: &[Label], new: &[Label]) -> Vec<Label> {
        let mut merged = Vec::with_capacity(old.len() + new.len());
        let mut i = 0;
        for &label in old {
            while i < new.len() && new[i].key() < label.key() {
                merged.push(new[i]);
                i += 1;
            }
            merged.push(label);
        }
        while i < new.len() {
            merged.push(new[i]);
            i += 1;
        }
        merged
    }

    /// Ignore an absent row. A source is removed only when a prior
    /// label with the same key dominates it at this depth.
    pub fn remove_dominated(&self, lines: u16, sources: &mut Vec<Label>, ceiling: Ceiling) {
        let depth = usize::from(lines);
        if depth < self.rows.len() {
            Self::filter(&self.rows[depth], sources, ceiling);
        }
    }

    /// `sources` must be sorted by `Label::key`.
    pub fn add(&mut self, lines: u16, sources: &[Label]) {
        let depth = usize::from(lines);
        while self.rows.len() <= depth {
            self.rows.push(Vec::new());
        }
        self.count += sources.len();
        let old = std::mem::take(&mut self.rows[depth]);
        self.rows[depth] = Self::merge(&old, sources);
    }
}

pub(super) fn filter(labels: &mut Vec<Label>, lines: u16, cut: Cut) {
    let mut kept = 0;
    let mut i = 0;
    while i < labels.len() {
        let label = labels[i];
        if cut.eligible(label.upper, lines) {
            labels[kept] = label;
            kept += 1;
        }
        i += 1;
    }
    labels.truncate(kept);
}

#[cfg(test)]
impl LabelsByDepth {
    pub fn has_labels(&self) -> bool {
        self.rows.iter().any(|row| !row.is_empty())
    }
}

#[test]
fn history_removes_exactly_the_labels_that_an_expanded_label_dominates() {
    use crate::tropical::tests::settings;
    use rand::{Rng, SeedableRng};
    use raphael_sim::{Action, SimulationState};

    let root = SimulationState::new(&settings(&[Action::BasicTouch]).simulator_settings);
    let mut rng = rand::rngs::StdRng::seed_from_u64(0);
    let mut dropped = 0;
    for ceiling in [Ceiling::from_root(10, 10), Ceiling::from_root(10, 5)] {
        let mut expanded = Expanded::new();
        let mut before: Vec<Label> = Vec::new();
        for _ in 0..4 {
            let mut sources: Vec<Label> = (0..200)
                .map(|_| {
                    let mut state = root;
                    state.progress = rng.random_range(0..8);
                    state.cp = rng.random_range(0..6);
                    state.durability = rng.random_range(0..6);
                    state.quality = rng.random_range(0..6);
                    Label {
                        state,
                        duration: rng.random_range(0..6),
                        action: super::ActionCombo::None,
                        parent: 0,
                        upper: 0,
                    }
                })
                .collect();
            sources.sort_by_key(Label::key);
            let fields = |l: &Label| (l.state, l.duration);
            let expected: Vec<_> = sources
                .iter()
                .filter(|l| {
                    !before
                        .iter()
                        .any(|a| a.key() == l.key() && a.dominates(**l, ceiling))
                })
                .map(fields)
                .collect();
            let total = sources.len();
            expanded.remove_dominated(3, &mut sources, ceiling);
            expanded.add(3, &sources);
            assert_eq!(sources.iter().map(fields).collect::<Vec<_>>(), expected);
            dropped += total - sources.len();
            before.extend(&sources);
            assert_eq!(expanded.rows[3].len(), before.len());
            assert!(expanded.rows[3].is_sorted_by_key(Label::key));
        }
        assert_eq!(expanded.count, before.len());
    }
    assert!(dropped > 0);
}
