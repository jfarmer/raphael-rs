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
