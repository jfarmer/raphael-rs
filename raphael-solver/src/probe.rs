//! Which prices `Bound::build` uses for its second table, and a log of the tables. This is for an
//! experiment and not for merging.
use std::sync::Mutex;

/// CP, durability, ticks and Heart and Soul, in units of `1 / UNIT`.
pub type Price = [i32; 4];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Second {
    /// The prices that `propose` finds from the cuts of the first table.
    #[default]
    Proposed,
    /// The prices at which `Classes::search` stopped.
    Last,
    /// The prices with the lowest bound that `Classes::search` evaluated.
    Best,
    /// The best prices of the classes, from a search that does not stop at the cap.
    Converged,
    Given(Price),
}

struct State {
    second: Second,
    /// Whether to log the best prices of the classes too. That takes work that the solver does not do.
    detail: bool,
    notes: Vec<String>,
    later_tables: usize,
}

static STATE: Mutex<State> = Mutex::new(State {
    second: Second::Proposed,
    detail: false,
    notes: Vec::new(),
    later_tables: 0,
});

pub fn start(second: Second, detail: bool) {
    let mut state = STATE.lock().unwrap();
    state.second = second;
    state.detail = detail;
    state.notes.clear();
    state.later_tables = 0;
}

/// The notes since `start`, and the number of tables that `choose_prices` added.
pub fn take() -> (Vec<String>, usize) {
    let mut state = STATE.lock().unwrap();
    (std::mem::take(&mut state.notes), state.later_tables)
}

pub(crate) fn second() -> Second {
    STATE.lock().unwrap().second
}

pub(crate) fn detail() -> bool {
    STATE.lock().unwrap().detail
}

pub(crate) fn note(note: String) {
    STATE.lock().unwrap().notes.push(note);
}

pub(crate) fn count_later_table() {
    STATE.lock().unwrap().later_tables += 1;
}
