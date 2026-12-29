//! How many labels of the proof would tables remove that count whole repairs?
use super::{
    ContourSolver, PooledQualityBound, SimulationState, Statistics, beam::Beam, bound::PlannedBound,
    expand::Cut,
};
use crate::{
    probe,
    tropical::{layer::PendingLabel, repair::whole_repairs},
};
use rayon::prelude::*;
use std::sync::atomic::Ordering::Relaxed;

const EIGHTHS: [i32; 9] = [4, 6, 7, 8, 9, 10, 12, 16, 24];

pub(super) fn run(solver: &ContourSolver<'_>, beam: &Beam, stats: &Statistics) {
    let (Some(best), Some(bound)) = (&beam.incumbent, solver.quality_bound.built()) else {
        return;
    };
    let settings = solver.query.settings();
    let sim = &settings.simulator_settings;
    let stop = solver.query.stop();
    let cut = Cut::new(Some(best), 0, sim.max_quality);
    let total: f64 = beam.samples.iter().map(|v| v.2).sum();
    // The labels that are needed even if the best macro is known from the start.
    let proof: Vec<_> =
        beam.samples.iter().filter(|(_, depth, _, v)| cut.eligible(v.upper, *depth)).collect();
    let weight: f64 = proof.iter().map(|v| v.2).sum();
    let shape = bound.shape();
    let base = f64::from(bound.rate().0) / f64::from(bound.rate().1);

    let all_terms = whole_repairs(sim, i32::from(sim.max_cp) + 20);
    // The proof labels, then the states of the best macro.
    let mut states: Vec<(u16, SimulationState)> =
        proof.iter().map(|(_, depth, _, v)| (*depth, v.state())).collect();
    states.extend((0..best.actions.len()).map(|n| {
        (n as u16, SimulationState::from_macro(sim, &best.actions[..n]).unwrap())
    }));
    let affordable = |s: &SimulationState| {
        let e = s.effects;
        let heart = e.heart_and_soul_available() || e.heart_and_soul_active();
        let cp = i32::from(s.cp) + if heart { 20 } else { 0 };
        &all_terms[..all_terms.partition_point(|t| t.0 <= cp)]
    };
    // For each table and state, the set of the terms that the table does not rule out.
    let mut passing: Vec<Vec<u64>> = Vec::new();
    let mut used = Vec::new();
    let mut tables = Vec::new();
    assert!(all_terms.len() <= 64);
    for eighths in EIGHTHS {
        probe::EIGHTHS.store(eighths, Relaxed);
        let mut cost = Statistics::default();
        let built = PlannedBound::new(settings, stop)
            .and_then(|planned| PooledQualityBound::build(planned, stop, &mut cost));
        probe::EIGHTHS.store(0, Relaxed);
        let Some(table) = built.as_ref().ok().and_then(|b| b.built()) else {
            tables.push(format!(r#"{{"eighths":{eighths},"error":true}}"#));
            continue;
        };
        passing.push(
            states
                .par_iter()
                .map(|(depth, s)| {
                    let uppers = table.upper_terms(*s, affordable(s));
                    (uppers.iter().enumerate())
                        .filter(|&(_, &u)| {
                            u >= 0 && cut.eligible(u.min(i32::from(sim.max_quality)) as u16, *depth)
                        })
                        .fold(0, |set, (i, _)| set | 1 << i)
                })
                .collect(),
        );
        used.push(eighths);
        tables.push(format!(
            r#"{{"eighths":{eighths},"rate":{},"values":{},"shape":"{}"}}"#,
            f64::from(table.rate().0) / f64::from(table.rate().1),
            cost.bound_values,
            table.shape()
        ));
    }
    let left = |tables: &[usize], i: usize| {
        tables.iter().fold(u64::MAX, |set, &t| set & passing[t][i])
    };
    let removed = |tables: &[usize]| {
        let gone = (0..proof.len()).filter(|&i| left(tables, i) == 0).map(|i| proof[i].2);
        gone.sum::<f64>() / weight
    };
    let mean = |count: &dyn Fn(usize) -> u32| {
        (0..proof.len()).map(|i| proof[i].2 * f64::from(count(i))).sum::<f64>() / weight
    };
    let all: Vec<_> = (0..passing.len()).collect();
    let single: Vec<_> = all.iter().map(|&t| format!("{:.4}", removed(&[t]))).collect();
    let (mut pair, mut pair_share) = ((0, 0), 0.0);
    let mut pairs = Vec::new();
    for a in 0..all.len() {
        for b in a + 1..all.len() {
            let share = removed(&[a, b]);
            pairs.push(format!("[{},{},{share:.4}]", used[a], used[b]));
            if share > pair_share {
                (pair, pair_share) = ((used[a], used[b]), share);
            }
        }
    }
    // Take the maximum over the terms for each table before the minimum over the tables.
    let merged = (0..proof.len())
        .filter(|&i| passing.iter().any(|sets| sets[i] == 0))
        .map(|i| proof[i].2)
        .sum::<f64>()
        / weight;
    let valid = (proof.len()..states.len()).all(|i| left(&all, i) != 0);
    probe::LOG.lock().unwrap().push(format!(
        r#"{{"best":{},"steps":{},"labels":{},"proof":{:.4},"samples":{},"base":{base},"values":{},"shape":"{shape}","valid":{valid},"single":[{}],"pair":[{},{}],"pair_share":{pair_share:.4},"pairs":[{}],"all":{:.4},"merged":{merged:.4},"terms":{:.2},"terms_left":{:.2},"tables":[{}]}}"#,
        best.score.quality,
        best.score.steps,
        stats.expanded_labels,
        weight / total,
        proof.len(),
        stats.bound_values,
        single.join(","),
        pair.0,
        pair.1,
        pairs.join(","),
        removed(&all),
        mean(&|i| affordable(&states[i].1).len() as u32),
        mean(&|i| left(&all, i).count_ones()),
        tables.join(",")
    ));
}
