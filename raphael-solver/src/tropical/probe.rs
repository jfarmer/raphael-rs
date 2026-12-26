//! Switches for measurements. See `sessions/2026-12-26-steady-hand`.
use std::sync::OnceLock;

fn number(name: &str) -> Option<u32> {
    std::env::var(name).ok()?.parse().ok()
}

pub(super) fn has(switch: u32) -> bool {
    static SWITCHES: OnceLock<u32> = OnceLock::new();
    SWITCHES.get_or_init(|| number("PROBE").unwrap_or(0)) & switch != 0
}

pub(super) fn floor() -> Option<u16> {
    number("PROBE_FLOOR").map(|x| x as u16)
}

/// The base progress of the craft.
pub(super) static BASE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

/// The step of 0.15 base progress that holds `progress`. Rounding only lowers a gain, so the sums
/// with the same unrounded value are at the upper end of a step.
pub(super) fn step(progress: u16) -> u16 {
    let base = BASE.load(std::sync::atomic::Ordering::Relaxed);
    (u32::from(progress) * 1000).div_ceil(150 * base) as u16
}
