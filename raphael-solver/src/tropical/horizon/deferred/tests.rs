use super::*;
use crate::{
    actions::ActionCombo,
    tropical::{layer::QueuedLayer, tests::settings},
};
use raphael_sim::{Action, SimulationState};

fn label(cp: u16, least_slow: u8, duration: u16) -> Label {
    Label {
        state: SimulationState {
            cp,
            ..SimulationState::new(&settings(&[]).simulator_settings)
        },
        duration,
        least_slow,
        parent: 0,
        action: Some(ActionCombo::Single(Action::BasicTouch)),
    }
}

fn admitted(deferred: &mut Deferred, most_slow: u8, depth: u16) -> Vec<(u16, u8)> {
    let mut pending = Pending::new();
    for _ in 0..depth {
        pending.advance();
    }
    deferred.admit(most_slow, &mut pending).unwrap();
    let QueuedLayer { layer, depth: at } = pending.advance();
    assert_eq!(at, depth);
    let groups = layer.prune(depth, ()).unwrap().into_groups();
    groups
        .into_iter()
        .flatten()
        .map(|x| (x.state.cp, x.least_slow))
        .collect()
}

#[test]
fn a_higher_limit_admits_each_label_once() {
    let mut deferred = Deferred::new();
    for (depth, cp, least_slow) in [(3, 50, 4), (3, 60, 5), (3, 70, 6), (4, 80, 5)] {
        deferred
            .push(depth, label(cp, least_slow, 2 * depth))
            .unwrap();
    }
    assert_eq!(deferred.next_limit(), Some(4));
    assert_eq!(admitted(&mut deferred, 4, 3), [(50, 4)]);
    assert_eq!(deferred.next_limit(), Some(5));
    assert_eq!(admitted(&mut deferred, 5, 3), [(60, 5)]);
    assert_eq!(admitted(&mut deferred, 5, 4), [(80, 5)]);
    assert_eq!(admitted(&mut deferred, 5, 4), []);
    assert_eq!(deferred.next_limit(), Some(6));
}

#[test]
fn a_finished_macro_excludes_only_slower_labels() {
    let mut deferred = Deferred::new();
    deferred.finish(label(10, 6, 20));
    deferred.finish(label(20, 5, 19));
    deferred.finish(label(30, 7, 21));
    assert!(deferred.finished(4).is_none());
    assert_eq!(deferred.finished(5).unwrap().state.cp, 20);
    deferred.push(3, label(50, 6, 6)).unwrap();
    assert_eq!(deferred.next_limit(), Some(5));
    deferred.push(3, label(60, 5, 6)).unwrap();
    assert_eq!(admitted(&mut deferred, 9, 3), [(60, 5)]);
}

#[test]
fn pruning_keeps_the_labels_that_can_win() {
    let mut deferred = Deferred::new();
    // Each is dominated by the one with the most CP and the same number of slow steps.
    for cp in 0..=LARGE as u16 {
        deferred.push(3, label(cp, 4, 6)).unwrap();
        deferred.push(3, label(cp, 6, 6)).unwrap();
    }
    deferred.finish(label(0, 5, 20));
    deferred.prune().unwrap();
    assert_eq!(deferred.count, 1);
    assert_eq!(admitted(&mut deferred, 9, 3), [(LARGE as u16, 4)]);
    assert_eq!(deferred.count, 0);
}
