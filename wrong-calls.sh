#!/bin/bash
# Both calls must be type errors: they use lowered settings where those of the craft are needed.
cat >> raphael-solver/src/tropical/horizon/settings.rs <<'RUST'
fn wrong(h: HorizonSettings, stop: &crate::AtomicFlag, stats: &mut super::Statistics) {
    let _ = HorizonSettings::new(*h);
    let _ = super::durability::progress_upper_bound(*h, stop, stats);
}
RUST
cargo check -p raphael-solver --message-format short 2>&1 | tee errors.txt
[ "$(grep -c 'E0308' errors.txt)" = 2 ] && [ "$(grep -c '^raphael.*error' errors.txt)" = 2 ]
