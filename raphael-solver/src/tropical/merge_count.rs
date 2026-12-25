//! Count the graph states that have the same moves. Not for merging.
use super::{CheckedSettings, graph::Moves};
use crate::{AtomicFlag, SolverSettings};
use raphael_sim::{Action, ActionMask, Settings};
use rustc_hash::FxHashMap;

/// `same` must be equal for one move to cover another, and `cost` must be no larger.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) struct Move {
    pub(super) child: usize,
    pub(super) same: [i32; 6],
    pub(super) cost: [i32; 4],
}

impl Move {
    fn covers(&self, b: &Self) -> bool {
        self.child == b.child
            && self.same == b.same
            && self.cost.iter().zip(b.cost).all(|(&a, b)| a <= b)
    }
}

type Signature = (usize, Vec<Move>, Vec<[Move; 2]>);

/// The coarsest partition that refinement finds, as the class of each node. Nodes of one class
/// have the same moves into the same classes after covered moves are removed, so by induction on
/// the budget they have the same values.
pub(super) fn classes(nodes: &[Moves<Move>]) -> Vec<usize> {
    let mut class = vec![0; nodes.len()];
    let mut count = 1;
    loop {
        let mut ids: FxHashMap<Signature, usize> = FxHashMap::default();
        let next: Vec<_> = (nodes.iter().zip(&class))
            .map(|(node, &own)| {
                let node = node.map(|m| Move {
                    child: if m.child == usize::MAX {
                        m.child
                    } else {
                        class[m.child]
                    },
                    ..*m
                });
                let mut single = node.single;
                single.sort_unstable();
                single.dedup();
                let kept: Vec<_> = (single.iter())
                    .filter(|b| !single.iter().any(|a| a != *b && a.covers(b)))
                    .copied()
                    .collect();
                let mut either = node.either;
                either.sort_unstable();
                either.dedup();
                let id = ids.len();
                *ids.entry((own, kept, either)).or_insert(id)
            })
            .collect();
        let found = ids.len();
        class = next;
        if found == count {
            return class;
        }
        count = found;
    }
}

pub(super) fn distinct(class: &[usize]) -> usize {
    class.iter().max().map_or(0, |most| most + 1)
}

#[test]
fn equal_and_covered_moves_merge_and_others_do_not() {
    let to = |child, cp| Move {
        child,
        same: [0; 6],
        cost: [cp, 0, 0, 0],
    };
    let node = |single: &[Move]| Moves {
        single: single.to_vec(),
        either: vec![],
    };
    // Nodes 0 and 1 differ only in a covered move, and node 2 costs more.
    let nodes = [
        node(&[to(3, 5)]),
        node(&[to(3, 5), to(3, 7)]),
        node(&[to(3, 6)]),
        node(&[]),
    ];
    let class = classes(&nodes);
    assert_eq!(class[0], class[1]);
    assert_eq!(distinct(&class), 3);
}

#[test]
#[ignore]
fn merge_count() {
    let stop = AtomicFlag::new();
    for line in include_str!("../../../merge-crafts.txt").lines() {
        let c: Vec<u16> = line.split(',').map(|x| x.parse().unwrap()).collect();
        let mut allowed_actions = ActionMask::regular();
        for (bit, action) in [
            (1, Action::HeartAndSoul),
            (2, Action::QuickInnovation),
            (4, Action::TrainedEye),
        ] {
            if c[8] & bit != 0 {
                allowed_actions = allowed_actions.add(action);
            }
        }
        let settings = SolverSettings {
            simulator_settings: Settings {
                max_cp: c[0],
                max_durability: c[1],
                max_progress: c[2],
                max_quality: c[3],
                base_progress: c[4],
                base_quality: c[5],
                job_level: c[6] as u8,
                allowed_actions,
                adversarial: c[9] == 1,
                backload_progress: c[11] == 1,
                stellar_steady_hand_charges: c[7] as u8,
            },
            allow_non_max_quality_solutions: c[10] == 0,
        };
        let settings = CheckedSettings::new(settings).unwrap();
        let contour = super::contour::merge_count(settings, &stop);
        let (horizon, durability) = super::horizon::merge_count(settings, &stop);
        println!(
            r#"COUNT {{"craft":"{line}","contour":{contour:?},"horizon":{horizon:?},"durability":{durability:?}}}"#
        );
    }
}
