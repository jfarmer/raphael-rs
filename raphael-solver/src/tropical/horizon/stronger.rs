//! Count what stronger comparisons would remove. Not for merging.
use super::{Label, best_quality};
use raphael_sim::Effects;
use rayon::prelude::*;

/// Fields in one word, each with an empty bit above it.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Word(u64);

const WIDE: [u32; 4] = [16, 14, 16, 9];
// Inner Quiet, Manipulation, Great Strides, Steady Hand, charges, Waste Not, Innovation, best quality.
const EFFECTS: [u32; 8] = [4, 4, 2, 2, 4, 4, 3, 17];

fn pack(fields: &[u32], widths: &[u32]) -> Word {
    let mut word = 0u64;
    for (&field, &width) in fields.iter().zip(widths) {
        assert!(u64::from(field) < 1 << width);
        word = word << (width + 1) | u64::from(field);
    }
    Word(word)
}

fn guard(widths: &[u32]) -> u64 {
    widths
        .iter()
        .fold(0, |word, &width| (word << (width + 1)) | 1 << width)
}

fn at_least(a: Word, b: Word, guard: u64) -> bool {
    ((a.0 | guard) - b.0) & guard == guard
}

#[derive(Clone, Copy)]
struct Item {
    key: (u64, u16, u16, u64),
    first: Word,
    second: Word,
    innovation: u8,
    exact_innovation: bool,
    group: u8,
    index: u32,
}

fn item(v: &Label, variant: u16, cap: u16, group: usize, index: usize) -> Item {
    let s = v.state;
    let e = s.effects;
    let has = |bit: u16| variant >> bit & 1 == 1;
    let limit = if has(8) { cap.into() } else { u32::MAX };
    let mut key = e;
    let mut fields = [0u32; 8];
    fields[7] = best_quality(s).min(limit);
    if has(1) {
        fields[0] = e.inner_quiet().into();
        key = key.with_inner_quiet(0);
    }
    if has(2) {
        fields[1] = e.manipulation().into();
        key = key.with_manipulation(0);
    }
    if has(3) {
        fields[2] = e.great_strides().into();
        key = key.with_great_strides(0);
    }
    if has(4) {
        key = key
            .with_trained_perfection_available(false)
            .with_trained_perfection_active(false)
            .with_heart_and_soul_available(false)
            .with_quick_innovation_available(false);
    }
    if has(5) {
        fields[3] = e.stellar_steady_hand().into();
        fields[4] = e.stellar_steady_hand_charges().into();
        key = key
            .with_stellar_steady_hand(0)
            .with_stellar_steady_hand_charges(0);
    }
    if has(6) {
        fields[5] = e.waste_not().into();
        key = key.with_waste_not(0);
    }
    if has(7) {
        fields[6] = e.innovation().into();
        key = key.with_innovation(0);
    }
    let mut key = (key.into_bits(), s.progress, 0, 0);
    if has(9) {
        key.3 |= u64::from(s.cp);
    }
    if has(10) {
        key.3 |= u64::from(s.quality) << 16 | u64::from(s.unreliable_quality) << 32;
    }
    if has(11) {
        key.3 |= u64::from(v.slow_steps) << 48;
    }
    if !has(0) {
        key.2 = s.durability;
    }
    let resources = [
        s.cp.into(),
        s.durability.into(),
        u32::from(s.quality).min(limit),
        255 - u32::from(v.slow_steps),
    ];
    Item {
        key,
        first: pack(&resources, &WIDE),
        second: pack(&fields, &EFFECTS),
        innovation: e.innovation(),
        exact_innovation: has(7) && e.quick_innovation_available(),
        group: group as u8,
        index: index as u32,
    }
}

fn flags(e: Effects) -> u8 {
    u8::from(e.trained_perfection_available())
        | u8::from(e.heart_and_soul_available()) << 1
        | u8::from(e.quick_innovation_available()) << 2
        | u8::from(e.trained_perfection_active()) << 3
}

/// Remove the labels that another one covers. The order of the others stays.
#[inline(never)]
pub(super) fn remove(groups: &mut [Vec<Label>], variant: u16, cap: u16) {
    let mut items: Vec<Item> = Vec::new();
    for (g, group) in groups.iter().enumerate() {
        items.extend(
            group
                .iter()
                .enumerate()
                .map(|(i, v)| item(v, variant, cap, g, i)),
        );
    }
    let flags_in_key = variant >> 4 & 1 == 0;
    let flag = |x: &Item| flags(groups[usize::from(x.group)][x.index as usize].state.effects);
    items.par_sort_unstable_by_key(|x| {
        (
            x.key,
            std::cmp::Reverse((x.first, x.second, flag(x))),
            x.group,
            x.index,
        )
    });
    let (g1, g2) = (guard(&WIDE), guard(&EFFECTS));
    let removed: Vec<(u8, u32)> = items
        .par_chunk_by(|a, b| a.key == b.key)
        .flat_map_iter(|run| {
            let mut kept: Vec<(Item, u8)> = Vec::new();
            let mut removed = Vec::new();
            let mut pairs = 0;
            for x in run {
                let f = flag(x);
                let covered = kept.iter().any(|(y, yf)| {
                    pairs += 1;
                    at_least(y.first, x.first, g1)
                        && at_least(y.second, x.second, g2)
                        && (flags_in_key || f & !yf == 0)
                        && (!x.exact_innovation || x.innovation == y.innovation)
                });
                if covered {
                    removed.push((x.group, x.index));
                } else {
                    kept.push((*x, f));
                }
            }
            crate::probe::add(crate::probe::Count::pairs, pairs);
            removed
        })
        .collect();
    let mut keep: Vec<Vec<bool>> = groups.iter().map(|x| vec![true; x.len()]).collect();
    for (g, i) in removed {
        keep[usize::from(g)][i as usize] = false;
    }
    for (group, keep) in groups.iter_mut().zip(keep) {
        let mut keep = keep.into_iter();
        group.retain(|_| keep.next().unwrap());
    }
}

/// Whether `a` is at least as good as `b` in everything and better in something.
fn better(a: &Label, b: &Label) -> bool {
    let (x, y) = (item(a, 511, u16::MAX, 0, 0), item(b, 511, u16::MAX, 0, 0));
    let (fx, fy) = (flags(a.state.effects), flags(b.state.effects));
    x.key == y.key
        && (x.first, x.second, fx) != (y.first, y.second, fy)
        && at_least(x.first, y.first, guard(&WIDE))
        && at_least(x.second, y.second, guard(&EFFECTS))
        && fy & !fx == 0
        && (!y.exact_innovation || y.innovation == x.innovation)
}

/// Whether the last two actions of `child` give a better state in the other order.
pub(super) fn swap_is_better(settings: &crate::SolverSettings, v: &Label, child: &Label) -> bool {
    let (Some(first), Some(second)) = (v.action, child.action) else {
        return false;
    };
    let swapped = crate::actions::use_action_combo(settings, v.before, second)
        .ok()
        .filter(|state| !state.is_final(&settings.simulator_settings))
        .and_then(|state| crate::actions::use_action_combo(settings, state, first).ok());
    swapped.is_some_and(|state| better(&Label { state, ..*child }, child))
}
